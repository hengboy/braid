// S15 — First-run agent setup and history import.
//
// Two dedicated local-embedded hosts with their own throwaway HOME prove the
// real onboarding gate end to end: the first HOME carries real Claude Code and
// Codex session-history JSONL fixtures for the sandbox Git project and plain
// folder, and the second stays empty to exercise the no-history state. Both
// pages opt out of the shared onboarding preference with `onboarded: false`
// and pair through the UI like a first-launch browser.

import {
  apiJson,
  cardByTitle,
  DEFAULT_TIMEOUT,
  LONG_TIMEOUT,
  openSettingsCategory,
  pairThroughUi,
  projectFolder,
  waitForBodyText,
  waitForWorkbench,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const SETUP_PAGE = '[data-testid="agent-setup-page"]';
const TIMELINE = '[data-testid="virtual-timeline-scroll"]';
const REPO_GROUP_LABEL = "github.com/braid-e2e/e2e-repo";
const HISTORY_SECTION = 'section[aria-label="Projects from agent history"]';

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
    .getByRole("button", { name: "Find my projects", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
}

/** Waits until one labelled Base UI checkbox reports the expected state. */
async function waitForCheckboxState(page, name, checked) {
  await page.waitForFunction(
    ({ label, wanted }) => {
      const boxes = Array.from(document.querySelectorAll('[role="checkbox"]'));
      const box = boxes.find(
        (element) => element.getAttribute("aria-label") === label,
      );
      return box?.getAttribute("aria-checked") === wanted;
    },
    { label: name, wanted: checked ? "true" : "false" },
    { timeout: DEFAULT_TIMEOUT },
  );
}

export default defineSuite({
  id: "S15",
  title: "First-run agent setup and history import",
  description:
    "First-launch onboarding on a local embedded host: provider readiness, real Claude Code and Codex history scan, selection controls, project/thread import, completion banner, Settings re-entry and the empty history state.",
  feature: "src/features/agent-setup",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S15-C01",
      title:
        "First-run setup imports real session history and persists completion",
      tags: ["core", "onboarding"],
      timeout: 300_000,
      async run(ctx) {
        const { host } = await startOnboardingHost(ctx, "s15-onboarding", {
          seedHistory: true,
        });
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
                    name: "Bring in your projects",
                    exact: true,
                  })
                  .isVisible(),
                "The guide must offer Bring in your projects before a scan.",
              );
              check(
                await page
                  .getByRole("button", {
                    name: "Find my projects",
                    exact: true,
                  })
                  .isVisible(),
                "The history scan control is missing.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S02",
            "Scan real Claude Code and Codex history for importable projects",
            async ({ check }) => {
              await page
                .getByRole("button", {
                  name: "Find my projects",
                  exact: true,
                })
                .click();
              const header = page
                .getByText(/Import 1 projects? and (?:its|their) threads/)
                .first();
              await header.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const count = page.getByText(
                "From your Claude Code and Codex history · 4 threads selected",
                { exact: true },
              );
              await count.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              check(
                /Import 1 projects? and (?:its|their) threads/.test(
                  (await header.textContent()) ?? "",
                ),
                "The scan must summarise one default-selected project.",
              );
              check(
                await count.isVisible(),
                "The default selection must report four selected threads.",
              );
              const review = page.getByRole("button", {
                name: "Review all 2",
                exact: true,
              });
              await review.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                await review.isVisible(),
                "The scan must offer to review both discovered folders.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S03",
            "Review the repository group, the other folder and selection counts",
            async ({ check }) => {
              await page
                .getByRole("button", { name: "Review all 2", exact: true })
                .click();
              await page
                .getByText("1 of 2 selected", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const repoGroup = page.locator(
                `[data-repo="${REPO_GROUP_LABEL}"]`,
              );
              await repoGroup.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                ((await repoGroup.textContent()) ?? "").includes(
                  REPO_GROUP_LABEL,
                ),
                "The repository group must show its normalized origin label.",
              );
              const repoCheckbox = page.getByRole("checkbox", {
                name: "e2e-repo",
                exact: true,
              });
              await repoCheckbox.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                (await repoCheckbox.getAttribute("aria-checked")) === "true",
                "The recent four-thread repository must be preselected.",
              );
              const otherFolders = page.getByRole("button", {
                name: "Other folders (1) · 0 selected",
                exact: true,
              });
              await otherFolders.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await otherFolders.click();
              const plainCheckbox = page.getByRole("checkbox", {
                name: "e2e-plain",
                exact: true,
              });
              await plainCheckbox.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                (await plainCheckbox.getAttribute("aria-checked")) === "false",
                "The one-thread non-Git folder must stay unselected by default.",
              );
              check(
                await page
                  .getByRole("button", { name: "Select all", exact: true })
                  .isVisible(),
                "The review controls are missing Select all.",
              );
              check(
                await page
                  .getByRole("button", { name: "Select none", exact: true })
                  .isVisible(),
                "The review controls are missing Select none.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S04",
            "Select none switches the primary action to the ready agent",
            async ({ check }) => {
              await page
                .getByRole("button", { name: "Select none", exact: true })
                .click();
              await page
                .getByText("0 of 2 selected", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await waitForCheckboxState(page, "e2e-repo", false);
              check(
                (await page
                  .getByRole("checkbox", { name: "e2e-plain", exact: true })
                  .getAttribute("aria-checked")) === "false",
                "No candidate may stay selected after Select none.",
              );
              await page
                .getByText("Import projects and their threads", {
                  exact: true,
                })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const startButton = page.getByRole("button", {
                name: /^Start with /,
              });
              await startButton.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const label = ((await startButton.textContent()) ?? "").trim();
              check(
                /^Start with .+/.test(label),
                `The empty selection must start with the ready agent, saw "${label}".`,
              );
              check(
                !/Import/.test(label),
                `The primary action must not import without a selection, saw "${label}".`,
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S05",
            "Reselect the repository, import it and land on the workbench summary",
            async ({ check }) => {
              await page
                .getByRole("checkbox", { name: "e2e-repo", exact: true })
                .click();
              await page
                .getByText("1 of 2 selected", { exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await waitForCheckboxState(page, "e2e-repo", true);
              await page
                .getByText(
                  "From your Claude Code and Codex history · 4 threads selected",
                  { exact: true },
                )
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const importButton = page.getByRole("button", {
                name: "Import 1 project and start",
                exact: true,
              });
              await importButton.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await importButton.click();
              await page
                .locator(SETUP_PAGE)
                .waitFor({ state: "hidden", timeout: LONG_TIMEOUT });
              await waitForWorkbench(page);
              await projectFolder(page, "e2e-repo").waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              await waitForBodyText(page, "Setup complete", LONG_TIMEOUT);
              await waitForBodyText(page, "Imported 1", LONG_TIMEOUT);
              const bodyText = (await page.locator("body").textContent()) ?? "";
              check(
                /Setup complete — .+ is ready and set as the default agent\./.test(
                  bodyText,
                ),
                "The workbench must show the green setup-complete banner.",
              );
              check(
                /Imported 1 projects? · 4 threads/.test(bodyText),
                "The setup-complete banner must summarise the imported projects and threads.",
              );
              check(
                (await page.locator(SETUP_PAGE).count()) === 0,
                "The onboarding guide must close after the import completes.",
              );
              check(
                (await projectFolder(page, "e2e-repo").count()) === 1,
                "The sidebar must list the imported e2e-repo project.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S06",
            "Completion persists preferences and imports four real threads with turns",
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
              check(
                typeof preferences.composerDefaults?.providerId === "string" &&
                  preferences.composerDefaults.providerId.length > 0,
                "braid.preferences must record composerDefaults.providerId.",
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
                threads.length === 4,
                `The imported project must hold 4 threads, saw ${threads.length}.`,
              );
              const claudeCount = threads.filter(
                (thread) => thread.provider === "claude",
              ).length;
              const codexCount = threads.filter(
                (thread) => thread.provider === "codex",
              ).length;
              check(
                claudeCount === 3 && codexCount === 1,
                `The imported threads must come from three Claude and one Codex session, saw ${claudeCount} and ${codexCount}.`,
              );
              for (let index = 1; index <= 4; index += 1) {
                check(
                  threads.some(
                    (thread) => thread.title === `E2E import hello ${index}`,
                  ),
                  `The imported threads are missing the title E2E import hello ${index}.`,
                );
              }

              for (const thread of threads) {
                const ordinal = Number(thread.title.split(" ").pop());
                const turnsResponse = await apiJson(
                  page,
                  `/api/threads/${thread.thread_id}/turns`,
                );
                const turns = Array.isArray(turnsResponse)
                  ? turnsResponse
                  : turnsResponse.turns;
                check(
                  turns.length === 2,
                  `Thread ${thread.title} must hold two imported turns, saw ${turns.length}.`,
                );
                for (const turn of turns) {
                  check(
                    turn.status === "completed",
                    `Thread ${thread.title} has a ${turn.status} imported turn.`,
                  );
                }
                check(
                  turns[0].user_message?.text === `E2E import hello ${ordinal}`,
                  `Thread ${thread.title} lost its first imported prompt.`,
                );
                check(
                  turns[0].assistant_message ===
                    `E2E imported answer ${ordinal}`,
                  `Thread ${thread.title} lost its first imported answer.`,
                );
                check(
                  turns[1].user_message?.text ===
                    `E2E import follow-up ${ordinal}`,
                  `Thread ${thread.title} lost its second imported prompt.`,
                );
                check(
                  turns[1].assistant_message ===
                    `E2E imported follow-up answer ${ordinal}`,
                  `Thread ${thread.title} lost its second imported answer.`,
                );
              }
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S07",
            "Open an imported thread and render its imported timeline",
            async ({ check }) => {
              const folder = projectFolder(page, "e2e-repo");
              await folder.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              if ((await folder.getAttribute("aria-expanded")) !== "true") {
                await folder.click();
              }
              const card = cardByTitle(page, "E2E import hello 1");
              await card.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await card.locator("button").first().click();
              const timeline = page.locator(TIMELINE);
              await timeline.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              await page.waitForFunction(
                ({ selector, needles }) => {
                  const root = document.querySelector(selector);
                  if (!root) return false;
                  const text = root.textContent ?? "";
                  return needles.every((needle) => text.includes(needle));
                },
                {
                  selector: TIMELINE,
                  needles: [
                    "E2E import hello 1",
                    "E2E imported answer 1",
                    "E2E imported follow-up answer 1",
                  ],
                },
                { timeout: LONG_TIMEOUT },
              );
              const userText = await timeline
                .locator('[data-message-author="user"]')
                .allTextContents();
              const assistantText = await timeline
                .locator('[data-message-author="assistant"]')
                .allTextContents();
              check(
                userText.some((text) => text.includes("E2E import hello 1")),
                "The timeline must render the imported user prompt.",
              );
              check(
                assistantText.some((text) =>
                  text.includes("E2E imported answer 1"),
                ),
                "The timeline must render the imported assistant answer.",
              );
              check(
                assistantText.some((text) =>
                  text.includes("E2E imported follow-up answer 1"),
                ),
                "The timeline must render the second imported assistant answer.",
              );
            },
            { page },
          );

          await ctx.step(
            "S15-C01-S08",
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
            "S15-C01-S09",
            "Open first-run guide shows the guide and Back returns to the workbench",
            async ({ check }) => {
              const dialog = page.getByRole("dialog", { name: "Settings" });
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
                  name: /^(You're set\.|Set up your agents\.)$/,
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
      title: "Empty local history shows the no-project-history state",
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
                    name: "Bring in your projects",
                    exact: true,
                  })
                  .isVisible(),
                "The fresh guide must offer Bring in your projects.",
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
                  name: "Find my projects",
                  exact: true,
                })
                .click();
              const empty = page.getByText("No project history found", {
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
                "An empty scan must explain that no project history was found.",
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
              check(
                (await page
                  .locator(HISTORY_SECTION)
                  .getByText(/^Import .* and their threads$/)
                  .count()) === 0,
                "The empty state must not render an import summary.",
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
                .getByText("No project history found", { exact: true })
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
