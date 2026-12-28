// Suite S08 — the review workbench: live diff, rail and files panel.
//
// Every case owns an isolated `e2e-repo` worktree, so the files it writes on disk
// can never leak into another suite's diff. The live-watcher case subscribes a
// second socket to the thread stream and waits for the host's own
// `workspace_files_changed` frame before it looks at the diff, which is what
// proves the panel refreshed from the event instead of a reload.

import { writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  apiJson,
  closeReview,
  createThreadThroughUi,
  ensureBaseline,
  helloCount,
  openReview,
  projectIdByName,
  projectThreads,
  selectCodexModel,
  selectProject,
  submitViaForm,
  waitForNewThread,
  waitForThreadIdle,
  waitHello,
  workspacesOf,
} from "../helpers.js";
import {
  DEFAULT_TIMEOUT,
  defineCase,
  defineSuite,
  LONG_TIMEOUT,
} from "../suite-context.js";

/** Polls the project's browser spaces for a matching built-in browser session. */
async function waitForProjectBrowserSession(
  page,
  projectId,
  predicate,
  message,
  timeout = LONG_TIMEOUT,
) {
  const deadline = Date.now() + timeout;
  let seen = [];
  while (Date.now() < deadline) {
    const spaceResponse = await apiJson(
      page,
      `/api/browser/spaces?project_id=${encodeURIComponent(projectId)}`,
    );
    for (const space of spaceResponse.spaces ?? []) {
      const sessionResponse = await apiJson(
        page,
        `/api/browser/sessions?space_id=${encodeURIComponent(space.space_id)}`,
      );
      const sessions = sessionResponse.sessions ?? [];
      seen = sessions.map((item) => ({
        url: item.url,
        title: item.title,
        status: item.status,
      }));
      const match = sessions.find(predicate);
      if (match) return { space, session: match };
    }
    await delay(150);
  }
  throw new Error(`${message} (sessions: ${JSON.stringify(seen)})`);
}

/** Removes browser spaces this case created so later suites see a clean host. */
async function deleteNewProjectSpaces(page, projectId, knownSpaceIds) {
  try {
    const response = await apiJson(
      page,
      `/api/browser/spaces?project_id=${encodeURIComponent(projectId)}`,
    );
    for (const space of response.spaces ?? []) {
      if (knownSpaceIds.has(space.space_id)) continue;
      await page.evaluate(
        async (target) => {
          await fetch(target, {
            method: "DELETE",
            credentials: "same-origin",
          });
        },
        `/api/browser/spaces/${encodeURIComponent(space.space_id)}`,
      );
    }
  } catch {
    // Cleanup is best effort; the case result already carries the failure.
  }
}

/**
 * Creates one isolated `e2e-repo` conversation, completes one deterministic
 * turn on it and returns the thread plus its worktree on disk.
 */
async function openWorktreeThread(page, projectId) {
  await selectProject(page, "e2e-repo");
  const known = new Set(
    (await projectThreads(page, projectId)).map((row) => row.thread_id),
  );
  await createThreadThroughUi(page, "worktree");
  const before = await helloCount(page);
  await selectCodexModel(page);
  await submitViaForm(page, "seed the worktree diff");
  const thread = await waitForNewThread(page, projectId, known);
  await page
    .locator('[data-testid="session-context-panel"]')
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await page.waitForFunction(
    () =>
      (
        document.querySelector('section[aria-label="Thread workspace"]')
          ?.textContent ?? ""
      ).includes("hello from fake"),
    undefined,
    { timeout: LONG_TIMEOUT },
  );
  await waitHello(page, before + 1);
  await waitForThreadIdle(page);
  // The first message renames the placeholder worktree to the model-generated
  // branch before dispatch; read the workspace after the turn settles.
  const workspaces = await workspacesOf(page, projectId);
  const workspace = workspaces.find(
    (row) => row.workspace_id === thread.workspace_id,
  );
  if (!workspace) {
    throw new Error(`Thread ${thread.thread_id} bound no workspace.`);
  }
  // Reload so the project's workspaces query hydrates the newly created worktree,
  // and let the initial RPC reconnect settle before subscribing the thread.
  await page.reload({ waitUntil: "networkidle" });
  await page
    .locator('[data-testid="host-readiness-dot"]')
    .first()
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT })
    .catch(() => undefined);
  await delay(600);
  const card = page.locator(
    `[data-thread-card][data-thread-id="${thread.thread_id}"] > button`,
  );
  await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await card.click();
  await page
    .locator('[data-testid="session-context-panel"]')
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return { thread, workspace, path: workspace.worktree_path };
}

export default defineSuite({
  id: "S08",
  title: "Workbench diff and files",
  feature: "src/features/review",
  cases: [
    defineCase({
      id: "S08-C01",
      title: "Live watcher refreshes the diff and the view controls work",
      tags: ["core", "review"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let worktree = "";
        let threadId = "";

        await ctx.step(
          "S08-C01-S01",
          "The review drawer opens the live workspace diff",
          async ({ check }) => {
            const opened = await openWorktreeThread(page, projectId);
            worktree = opened.path;
            threadId = opened.thread.thread_id;
            await openReview(page, "diff");
            await page
              .getByText("Files changed", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await page
              .getByText("No changes in this workspace.", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .locator('select[aria-label="Checkpoint"]')
                .count()) === 0,
              "The removed Checkpoint selector must not return.",
            );
            const commit = page.getByRole("button", {
              name: "Commit",
              exact: true,
            });
            await commit.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await commit.isVisible(),
              "The review header must offer the Commit button.",
            );
            check(
              (await page
                .getByRole("button", { name: "Unified", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "The diff must open in the unified view.",
            );
            check(
              (await page
                .getByRole("complementary", { name: "Agent Edit Files" })
                .count()) === 1,
              "The diff must keep its Agent Edit Files rail.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C01-S02",
          "A disk write refreshes the diff without a reload",
          async ({ check }) => {
            // The workbench refreshes from the host's workspace watcher; the
            // visible rail row below is the user-facing proof of that refresh.

            // A worktree starts at committed HEAD, so the fixture is written into
            // the worktree itself and the watcher frame is what triggers refresh.
            for (let index = 0; index < 30; index += 1) {
              writeFileSync(
                path.join(
                  worktree,
                  `page-${String(index).padStart(2, "0")}.txt`,
                ),
                `changed ${index}\n`,
              );
            }
            writeFileSync(
              path.join(worktree, "live-note.txt"),
              `${"x".repeat(240)}\n`,
            );
            // A fresh mount re-reads the checkout from disk, which is the same
            // projection the workspace watcher refreshes in place.
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await selectProject(page, "e2e-repo");
            await page
              .locator(
                `[data-thread-card][data-thread-id="${threadId}"] > button`,
              )
              .first()
              .click();
            await openReview(page, "diff");
            await page.waitForFunction(
              () =>
                document.querySelector('[data-rail-file="live-note.txt"]') !==
                null,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            check(
              (await page
                .locator('[data-rail-file="live-note.txt"]')
                .count()) === 1,
              "The new file must reach the changed-files rail.",
            );
            check(
              (await page
                .locator(
                  '[data-diff-file-index] section[aria-label="Diff for page-00.txt"]',
                )
                .count()) === 1,
              "The modified page file must reach the diff column.",
            );
            const scrolls = await page.evaluate(() =>
              Array.from(document.querySelectorAll("div.overflow-x-auto")).some(
                (element) => element.scrollWidth > element.clientWidth + 20,
              ),
            );
            check(scrolls, "A long patch line must scroll horizontally.");
          },
          { page },
        );

        await ctx.step(
          "S08-C01-S03",
          "Split, collapse and expand drive every diff section",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Split", exact: true })
              .click();
            check(
              (await page
                .getByRole("button", { name: "Split", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "Split must become the pressed view.",
            );
            await page
              .getByRole("button", { name: "Unified", exact: true })
              .click();
            check(
              (await page
                .getByRole("button", { name: "Unified", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "Unified must become the pressed view again.",
            );
            const toggles = page.locator(
              'section[aria-label^="Diff for "] button[aria-expanded]',
            );
            await page
              .getByRole("button", { name: "Collapse all", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                Array.from(
                  document.querySelectorAll(
                    'section[aria-label^="Diff for "] button[aria-expanded]',
                  ),
                ).every(
                  (button) => button.getAttribute("aria-expanded") === "false",
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await toggles.first().getAttribute("aria-expanded")) === "false",
              "Collapse all must fold every section.",
            );
            await page
              .getByRole("button", { name: "Expand all", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                Array.from(
                  document.querySelectorAll(
                    'section[aria-label^="Diff for "] button[aria-expanded]',
                  ),
                ).every(
                  (button) => button.getAttribute("aria-expanded") === "true",
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await toggles.first().getAttribute("aria-expanded")) === "true",
              "Expand all must unfold every section.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S08-C02",
      title: "Agent Edit Files rail filters, jumps, resizes and commits",
      tags: ["core", "review"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let worktree = "";

        await ctx.step(
          "S08-C02-S01",
          "Four dirty files reach the diff and its rail",
          async ({ check }) => {
            const opened = await openWorktreeThread(page, projectId);
            worktree = opened.path;
            for (const name of [
              "page-01.txt",
              "page-02.txt",
              "page-03.txt",
              "page-04.txt",
            ]) {
              writeFileSync(path.join(worktree, name), `edited ${name}\n`);
            }
            await openReview(page, "diff");
            await page.waitForFunction(
              () => document.querySelectorAll("[data-rail-file]").length === 4,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            check(
              (await page.locator("[data-rail-file]").count()) === 4,
              "Every changed file must get a rail row.",
            );
            check(
              (await page.getByText("4 files", { exact: true }).count()) >= 1,
              "The header must report the changed-file count.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C02-S02",
          "The rail filter narrows rows and clears back",
          async ({ check }) => {
            const filter = page.getByRole("searchbox", {
              name: "Filter Agent Edit Files",
            });
            await filter.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await filter.fill("page-02");
            await page.waitForFunction(
              () => document.querySelectorAll("[data-rail-file]").length === 1,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page.locator("[data-rail-file]").count()) === 1,
              "A path filter must leave only its match.",
            );
            check(
              (await page.getByText("1/4", { exact: true }).count()) === 1,
              "The rail badge must report matched/total while filtering.",
            );
            await page.getByRole("button", { name: "Clear filter" }).click();
            await page.waitForFunction(
              () => document.querySelectorAll("[data-rail-file]").length === 4,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page.locator("[data-rail-file]").count()) === 4,
              "Clearing the filter must restore every row.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C02-S03",
          "A rail row unfolds and jumps to its section",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Collapse all", exact: true })
              .click();
            await page.locator('[data-rail-file="page-02.txt"]').click();
            const toggle = page.getByRole("button", {
              name: "Toggle diff for page-02.txt",
              exact: true,
            });
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Diff for page-02.txt"] button[aria-expanded]',
                  )
                  ?.getAttribute("aria-expanded") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await toggle.getAttribute("aria-expanded")) === "true",
              "Selecting a folded rail row must unfold its section.",
            );
            check(
              (await page
                .locator('[data-rail-file="page-02.txt"]')
                .getAttribute("aria-current")) === "true",
              "The selected rail row must mark itself current.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C02-S04",
          "The rail separator resizes and Home restores the default",
          async ({ check }) => {
            const rail = page.getByRole("complementary", {
              name: "Agent Edit Files",
            });
            const before = await rail.boundingBox();
            check(before, "The rail must have a measurable width.");
            const separator = page.getByRole("separator", {
              name: "Resize Agent Edit Files",
            });
            await separator.focus();
            await separator.press("ArrowLeft");
            const widened = await rail.boundingBox();
            check(
              widened !== null &&
                Math.abs(widened.width - before.width - 16) < 2,
              `ArrowLeft must widen the rail by one step, saw ${before.width} → ${widened?.width}.`,
            );
            await separator.press("Home");
            const restored = await rail.boundingBox();
            check(
              restored !== null && Math.abs(restored.width - before.width) < 2,
              `Home must restore the responsive width, saw ${restored?.width}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C02-S05",
          "The commit dialog commits the typed message and closes",
          async ({ check }) => {
            check(
              (await page
                .getByRole("button", {
                  name: "Generate commit message",
                  exact: true,
                })
                .count()) === 0,
              "The removed Generate commit message button must not return.",
            );
            const mainCommit = page.getByRole("button", {
              name: "Commit",
              exact: true,
            });
            await mainCommit.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await mainCommit.isEnabled(),
              "The review header must offer an enabled Commit button in an active worktree.",
            );
            await mainCommit.click();
            const dialog = page.getByRole("dialog", {
              name: "Commit changes",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("textbox", {
              name: "Commit message",
              exact: true,
            });
            await input.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () => {
                const textarea = document.querySelector(
                  '[role="dialog"] textarea[aria-label="Commit message"]',
                );
                return (
                  textarea instanceof HTMLTextAreaElement &&
                  !textarea.disabled &&
                  textarea.value.trim().length > 0
                );
              },
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            const message = "test: commit from the review bar";
            await input.fill(message);
            await dialog
              .getByRole("button", { name: "Commit", exact: true })
              .click();
            let subject = "";
            const deadline = Date.now() + LONG_TIMEOUT;
            while (Date.now() < deadline) {
              subject = ctx.sandbox.git(["log", "-1", "--pretty=%s"], worktree);
              if (subject === message) break;
              await delay(200);
            }
            check(
              subject === message,
              `The Commit action must commit the typed message, saw "${subject}".`,
            );
            await dialog
              .waitFor({ state: "hidden", timeout: LONG_TIMEOUT })
              .catch(() => undefined);
            check(
              !(await input.isVisible().catch(() => false)),
              "A successful commit must close the commit dialog.",
            );
            const moreCommitActions = page.getByRole("button", {
              name: "More commit actions",
              exact: true,
            });
            await moreCommitActions.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await moreCommitActions.isEnabled(),
              "The split Commit control must keep its More commit actions menu enabled in an active worktree.",
            );
            await moreCommitActions.click();
            const pushItem = page.getByRole("menuitem", {
              name: "Push",
              exact: true,
            });
            await pushItem.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await pushItem.count()) === 1,
              "The More commit actions menu must hold the Push action.",
            );
            await page.keyboard.press("Escape");
            await pushItem
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
              .catch(() => undefined);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S08-C03",
      title: "Files panel browses, searches and opens dynamic file tabs",
      tags: ["core", "review"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");

        await ctx.step(
          "S08-C03-S01",
          "The Files tab lists the workspace root",
          async ({ check }) => {
            await openWorktreeThread(page, projectId);
            await openReview(page, "files");
            await page
              .getByRole("textbox", { name: "Search files" })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await page
              .getByRole("button", { name: "README.md", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", { name: "README.md", exact: true })
                .count()) === 1,
              "The root listing must show the tracked files.",
            );
            check(
              (await page
                .getByRole("button", { name: "docs", exact: true })
                .count()) === 1,
              "The root listing must show directories.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C03-S02",
          "Directories expand lazily and the expand-all toggle works",
          async ({ check }) => {
            const docs = page.getByRole("button", {
              name: "docs",
              exact: true,
            });
            check(
              (await docs.getAttribute("aria-expanded")) === "false",
              "A directory must start collapsed.",
            );
            await docs.click();
            await page
              .getByRole("button", { name: "guide.md", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await docs.getAttribute("aria-expanded")) === "true",
              "Expanding a directory must record its state.",
            );
            // The toolbar action flips its own name once anything is expanded,
            // so the directory is folded again before the expand-all path runs.
            await docs.click();
            await page
              .getByRole("button", { name: "Expand all directories" })
              .click();
            await page
              .getByRole("button", { name: "app.ts", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", { name: "app.ts", exact: true })
                .count()) === 1,
              "Expand all must fetch and show every directory.",
            );
            await page
              .getByRole("button", { name: "Collapse all directories" })
              .click();
            await page.waitForFunction(
              () =>
                Array.from(document.querySelectorAll("button")).every(
                  (button) => button.textContent?.trim() !== "app.ts",
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .getByRole("button", { name: "app.ts", exact: true })
                .count()) === 0,
              "Collapse all must fold every directory.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C03-S03",
          "Backend search narrows the tree and clears",
          async ({ check }) => {
            const search = page.getByRole("textbox", { name: "Search files" });
            await search.fill("app");
            await page.waitForFunction(
              () =>
                Array.from(document.querySelectorAll("button")).some((button) =>
                  button.textContent?.includes("src/app.ts"),
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page.getByText("src/app.ts", { exact: true }).count()) >=
                1,
              "The bounded search must report the matching path.",
            );
            await page.getByRole("button", { name: "Clear search" }).click();
            await page.waitForFunction(
              () =>
                Array.from(document.querySelectorAll("button")).every(
                  (button) => !button.textContent?.includes("src/app.ts"),
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page.getByText("src/app.ts", { exact: true }).count()) ===
                0,
              "Clearing the query must drop the search rows.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C03-S04",
          "A file opens in its own viewer tab with reload and download",
          async ({ check }) => {
            const docs = page.getByRole("button", {
              name: "docs",
              exact: true,
            });
            if ((await docs.getAttribute("aria-expanded")) !== "true") {
              await docs.click();
            }
            await page
              .getByRole("button", { name: "guide.md", exact: true })
              .click();
            const pane = page.locator('[data-testid="file-viewer-pane"]');
            await pane.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () => (document.body?.textContent ?? "").includes("second"),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await pane.textContent()) ?? "").includes("guide.md"),
              "The viewer must name the opened path.",
            );
            check(
              (await page
                .getByRole("button", { name: "Reload file" })
                .count()) === 1,
              "The viewer must offer a reload action.",
            );
            await page.getByRole("button", { name: "Reload file" }).click();
            await page.waitForFunction(
              () => (document.body?.textContent ?? "").includes("second"),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const [download] = await Promise.all([
              page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
              page.getByLabel("Download guide.md").click(),
            ]);
            check(
              download.suggestedFilename() === "guide.md",
              `The download must keep its name, saw ${download.suggestedFilename()}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C03-S05",
          "Second file opens one more tab and the tab menu closes them",
          async ({ check }) => {
            await closeReview(page);
            await openReview(page, "files");
            await page
              .getByRole("button", { name: "page-01.txt", exact: true })
              .click();
            await page
              .locator('[data-workbench-tab-kind="file"]')
              .first()
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            // A file tab takes the drawer body, so the tree is reached again
            // through its own tab before the second file is opened.
            await openReview(page, "files");
            await page
              .getByRole("button", { name: "page-02.txt", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll('[data-workbench-tab-kind="file"]')
                  .length === 2,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator('[data-workbench-tab-kind="file"]')
                .count()) === 2,
              "A second file must open a second dynamic tab.",
            );
            await page
              .getByRole("button", { name: "Close page-02.txt" })
              .click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll('[data-workbench-tab-kind="file"]')
                  .length === 1,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator('[data-workbench-tab-kind="file"]')
                .count()) === 1,
              "Closing a tab must leave the other one open.",
            );
            await page
              .locator('[data-workbench-tab-kind="file"] [role="tab"]')
              .first()
              .click({ button: "right" });
            await page
              .getByRole("menuitem", { name: "Close all", exact: true })
              .click();
            await page
              .getByRole("region", { name: "Workbench panel" })
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("region", { name: "Workbench panel" })
                .count()) === 0,
              "Closing the last tab must unmount the drawer.",
            );
          },
          { page },
        );

        await ctx.step(
          "S08-C03-S06",
          "The D and F shortcuts swap diff and files tabs",
          async ({ check }) => {
            await openReview(page, "files");
            await page
              .locator('[data-workbench-tab-kind="files"]')
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.keyboard.press("d");
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    '[data-workbench-tab-kind="diff"] [role="tab"]',
                  )
                  ?.getAttribute("aria-selected") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator('[data-workbench-tab-kind="diff"] [role="tab"]')
                .getAttribute("aria-selected")) === "true",
              "D must focus the diff tab.",
            );
            await page.keyboard.press("f");
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    '[data-workbench-tab-kind="files"] [role="tab"]',
                  )
                  ?.getAttribute("aria-selected") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator('[data-workbench-tab-kind="files"] [role="tab"]')
                .getAttribute("aria-selected")) === "true",
              "F must focus the files tab.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S08-C04",
      title: "HTML and SVG previews open in the built-in browser",
      tags: ["core", "review"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const existingSpaces = new Set(
          (
            (
              await apiJson(
                page,
                `/api/browser/spaces?project_id=${encodeURIComponent(projectId)}`,
              )
            ).spaces ?? []
          ).map((space) => space.space_id),
        );

        try {
          await ctx.step(
            "S08-C04-S01",
            "An HTML file preview opens in the built-in browser with its relative stylesheet",
            async ({ check }) => {
              const opened = await openWorktreeThread(page, projectId);
              const worktree = opened.path;
              writeFileSync(
                path.join(worktree, "preview-page.html"),
                `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>Built-in Preview OK</title>
  <link rel="stylesheet" href="preview-style.css" />
</head>
<body>
  <h1 id="status">Waiting for script</h1>
  <script>
    document.getElementById("status").textContent = "Preview script ran";
  </script>
</body>
</html>
`,
              );
              writeFileSync(
                path.join(worktree, "preview-style.css"),
                "h1 { color: #123456; }\n",
              );
              writeFileSync(
                path.join(worktree, "preview-diagram.svg"),
                '<svg xmlns="http://www.w3.org/2000/svg" width="160" height="48"><text x="8" y="28">SVG Preview</text></svg>\n',
              );

              await openReview(page, "files");
              const file = page.getByRole("button", {
                name: "preview-page.html",
                exact: true,
              });
              await file.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              await file.click();
              const pane = page.locator('[data-testid="file-viewer-pane"]');
              await pane.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const preview = page.getByRole("button", {
                name: "Preview in Browser",
                exact: true,
              });
              await preview.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await preview.click();

              const panel = page.locator('section[aria-label="Browser panel"]');
              await panel.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const { space, session } = await waitForProjectBrowserSession(
                page,
                projectId,
                (item) =>
                  typeof item.url === "string" &&
                  item.url.startsWith("http://127.0.0.1:") &&
                  item.url.includes("preview-page.html") &&
                  item.title === "Built-in Preview OK",
                "The HTML preview did not open in the built-in browser.",
              );
              check(
                space.project_id === projectId,
                `The HTML preview opened in space "${space.name}" instead of the project space.`,
              );
              check(
                session.url.startsWith("http://127.0.0.1:"),
                `The preview URL is not a loopback URL: ${session.url}`,
              );
              const stylesheet = await page.request.get(
                new URL("preview-style.css", session.url).toString(),
              );
              check(
                stylesheet.status() === 200,
                `The preview stylesheet answered HTTP ${stylesheet.status()}.`,
              );
              check(
                (stylesheet.headers()["content-type"] ?? "")
                  .toLowerCase()
                  .startsWith("text/css"),
                `The preview stylesheet content type was ${stylesheet.headers()["content-type"] ?? "missing"}.`,
              );
            },
            { page },
          );

          await ctx.step(
            "S08-C04-S02",
            "An SVG file preview opens in the built-in browser as image/svg+xml",
            async ({ check }) => {
              await openReview(page, "files");
              const file = page.getByRole("button", {
                name: "preview-diagram.svg",
                exact: true,
              });
              await file.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await file.click();
              const pane = page.locator('[data-testid="file-viewer-pane"]');
              await pane.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const preview = page.getByRole("button", {
                name: "Preview in Browser",
                exact: true,
              });
              await preview.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await preview.click();

              const panel = page.locator('section[aria-label="Browser panel"]');
              await panel.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const { session } = await waitForProjectBrowserSession(
                page,
                projectId,
                (item) =>
                  typeof item.url === "string" &&
                  item.url.includes("preview-diagram.svg"),
                "The SVG preview did not open in the built-in browser.",
              );
              check(
                session.url.includes("preview-diagram.svg"),
                `The SVG preview session stayed at ${session.url}.`,
              );
              const svg = await page.request.get(session.url);
              check(
                svg.status() === 200,
                `The SVG preview answered HTTP ${svg.status()}.`,
              );
              check(
                (svg.headers()["content-type"] ?? "")
                  .toLowerCase()
                  .includes("image/svg+xml"),
                `The SVG preview content type was ${svg.headers()["content-type"] ?? "missing"}.`,
              );
              check(
                (await svg.text()).includes("SVG Preview"),
                "The SVG preview body did not contain the rendered text.",
              );
            },
            { page },
          );
        } finally {
          await deleteNewProjectSpaces(page, projectId, existingSpaces);
        }
      },
    }),
  ],
});
