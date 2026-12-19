// Suite S09 — checkpoints, worktree guards, forks and capability hints.
//
// Each case owns its isolated `e2e-repo` worktree, so the files it writes and the
// checkpoints it restores never touch another suite's checkout. The oversize-skip
// case relies on the sandbox's `checkpoint_max_file_bytes = 1024` host config and
// on the adapter rejecting nothing: a 4 KiB file is simply left out of the
// snapshot, which is what the confirm dialog then reports.

import { existsSync, writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  apiJson,
  closeRunningPtySessions,
  createThreadThroughUi,
  ensureBaseline,
  ensureProject,
  helloCount,
  openReview,
  projectIdByName,
  rawRpc,
  selectCodexModel,
  selectProject,
  submitViaForm,
  waitForBodyText,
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

/** Thread rows of one project through the authenticated HTTP projection. */
async function projectThreads(page, projectId) {
  const response = await apiJson(page, `/api/projects/${projectId}/threads`);
  return Array.isArray(response) ? response : response.threads;
}

/** Waits for the thread row this case just created. */
async function waitForNewThread(
  page,
  projectId,
  known,
  timeout = LONG_TIMEOUT,
) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const fresh = (await projectThreads(page, projectId)).filter(
      (row) => !known.has(row.thread_id),
    );
    if (fresh.length > 0) return fresh[0];
    await delay(200);
  }
  throw new Error(`No new thread appeared in project ${projectId}`);
}

/** Checkpoint rows of one thread, read through the authenticated HTTP layer. */
async function threadCheckpoints(page, threadId) {
  const response = await apiJson(page, `/api/threads/${threadId}/checkpoints`);
  return Array.isArray(response) ? response : response.checkpoints;
}

/** Waits until the thread owns at least one committed checkpoint. */
async function waitThreadCheckpoint(page, threadId, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const rows = await threadCheckpoints(page, threadId);
    if (rows.length > 0) return rows;
    await delay(200);
  }
  throw new Error(`No checkpoint was committed for thread ${threadId}`);
}

/** Polls a filesystem predicate so a restore is observed before asserting. */
async function waitForFs(predicate, description, timeout = DEFAULT_TIMEOUT) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await delay(100);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

/**
 * Creates one isolated conversation, completes one deterministic turn and
 * returns the thread, its workspace row and the checkout path on disk.
 */
async function startWorktreeThread(page, projectId, prompt) {
  await selectProject(page, "e2e-repo");
  const known = new Set(
    (await projectThreads(page, projectId)).map((row) => row.thread_id),
  );
  await createThreadThroughUi(page, "worktree");
  await selectCodexModel(page);
  const before = await helloCount(page);
  await submitViaForm(page, prompt);
  const thread = await waitForNewThread(page, projectId, known);
  const workspaces = await workspacesOf(page, projectId);
  const workspace = workspaces.find(
    (row) => row.workspace_id === thread.workspace_id,
  );
  if (!workspace)
    throw new Error(`Thread ${thread.thread_id} bound no workspace.`);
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
  await waitThreadCheckpoint(page, thread.thread_id);
  // Reload so the project's workspaces query hydrates the newly created worktree.
  await page.reload({ waitUntil: "networkidle" });
  const card = page.locator(
    `[data-thread-card][data-thread-id="${thread.thread_id}"] > button`,
  );
  await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await card.click();
  await page
    .locator('[data-testid="session-context-panel"]')
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  // Wait for the committed turn snapshot after the reload so the checkpoint
  // restore command can name the turn that owns the checkpoint.
  await page.waitForFunction(
    (expected) => {
      const text =
        document.querySelector('section[aria-label="Thread workspace"]')
          ?.textContent ?? "";
      return text.includes(expected) && text.includes("hello from fake");
    },
    prompt,
    { timeout: LONG_TIMEOUT },
  );
  return { thread, workspace, path: workspace.worktree_path };
}

export default defineSuite({
  id: "S09",
  title: "Git checkpoints and worktree guards",
  feature: "src/features/thread",
  cases: [
    defineCase({
      id: "S09-C01",
      title: "Checkpoint restore rewrites the worktree and Undo reverses it",
      tags: ["core", "git"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let worktree = "";
        let tracked = "";
        let untracked = "";

        await ctx.step(
          "S09-C01-S01",
          "A completed turn commits a restorable checkpoint",
          async ({ check }) => {
            const started = await startWorktreeThread(
              page,
              projectId,
              "checkpoint turn one",
            );
            worktree = started.path;
            const rows = await waitThreadCheckpoint(
              page,
              started.thread.thread_id,
            );
            check(
              rows.length >= 1,
              "The turn must commit at least one checkpoint.",
            );
            tracked = path.join(worktree, "tracked-added.txt");
            untracked = path.join(worktree, "untracked-added.txt");
          },
          { page },
        );

        await ctx.step(
          "S09-C01-S02",
          "Restoring the checkpoint removes both added files",
          async ({ check }) => {
            writeFileSync(tracked, "tracked after checkpoint\n");
            ctx.sandbox.git(["add", "tracked-added.txt"], worktree);
            writeFileSync(untracked, "untracked after checkpoint\n");
            await openReview(page, "diff");
            await page
              .getByRole("button", { name: "Restore", exact: true })
              .first()
              .click();
            await waitForFs(
              () => !existsSync(tracked) && !existsSync(untracked),
              "the restore to remove both added files",
            );
            check(
              !existsSync(tracked) && !existsSync(untracked),
              "A files restore must delete the added paths.",
            );
            await waitForThreadIdle(page);
          },
          { page },
        );

        await ctx.step(
          "S09-C01-S03",
          "Undo restores the pre-rollback worktree",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Undo", exact: true })
              .click();
            await waitForFs(
              () => existsSync(tracked) && existsSync(untracked),
              "the undo to bring both added files back",
            );
            check(
              existsSync(tracked) && existsSync(untracked),
              "Undo must restore the worktree the rollback replaced.",
            );
            check(
              (await page
                .locator('div[role="alert"]', { hasText: "Dismiss" })
                .count()) === 0,
              "A successful undo must not raise a review alert.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S09-C02",
      title: "Oversize files are skipped, disclosed and preserved",
      tags: ["core", "git"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let worktree = "";
        let skippedFile = "";
        let tracked = "";
        let untracked = "";

        await ctx.step(
          "S09-C02-S01",
          "The first turn commits its checkpoint",
          async ({ check }) => {
            const started = await startWorktreeThread(
              page,
              projectId,
              "checkpoint turn one",
            );
            worktree = started.path;
            const rows = await waitThreadCheckpoint(
              page,
              started.thread.thread_id,
            );
            check(rows.length >= 1, "The first turn must commit a checkpoint.");
            skippedFile = path.join(worktree, "skipped-big.bin");
            tracked = path.join(worktree, "tracked-added.txt");
            untracked = path.join(worktree, "untracked-added.txt");
          },
          { page },
        );

        await ctx.step(
          "S09-C02-S02",
          "The next checkpoint reports the skipped path",
          async ({ check }) => {
            writeFileSync(skippedFile, Buffer.alloc(4096, 0x5a));
            const beforeResponses = await page.evaluate(
              () =>
                (
                  document.querySelector(
                    'section[aria-label="Thread workspace"]',
                  )?.textContent ?? ""
                ).match(/hello from fake/g)?.length ?? 0,
            );
            await submitViaForm(page, "checkpoint turn two");
            await page.waitForFunction(
              (target) =>
                (
                  document.querySelector(
                    'section[aria-label="Thread workspace"]',
                  )?.textContent ?? ""
                ).match(/hello from fake/g)?.length >= target,
              beforeResponses + 1,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);
            await waitForBodyText(
              page,
              "checkpoint skipped 1 path(s) beyond the snapshot budget",
            );
            writeFileSync(tracked, "tracked after checkpoint\n");
            ctx.sandbox.git(["add", "tracked-added.txt"], worktree);
            writeFileSync(untracked, "untracked after checkpoint\n");
            check(
              existsSync(skippedFile),
              "The oversize file must stay on disk untouched.",
            );
            await openReview(page, "diff");
            await page
              .getByRole("button", { name: "Restore", exact: true })
              .first()
              .click();
            const dialog = page.getByRole("dialog", {
              name: /Confirm skipped files/i,
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const text = (await dialog.textContent()) ?? "";
            check(
              text.includes("skipped-big.bin"),
              `The confirm dialog must list the skipped path: ${text}`,
            );
            check(
              text.includes("stay untouched on disk") &&
                text.includes("cannot be undone"),
              "The dialog must disclose preservation and overwrite.",
            );
            check(
              existsSync(tracked) && existsSync(untracked),
              "Nothing may be written before the confirmation.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C02-S03",
          "Confirming preserves the skipped path and applies the restore",
          async ({ check }) => {
            await page
              .getByRole("dialog", { name: /Confirm skipped files/i })
              .getByRole("button", { name: "Confirm restore", exact: true })
              .click();
            await waitForFs(
              () =>
                existsSync(skippedFile) &&
                !existsSync(tracked) &&
                !existsSync(untracked),
              "the confirmed restore to keep the skipped file and drop the added ones",
            );
            check(
              existsSync(skippedFile),
              "The skipped file must never be overwritten by the restore.",
            );
            check(
              !existsSync(tracked) && !existsSync(untracked),
              "The confirmed restore must still apply the captured tree.",
            );
            await waitForThreadIdle(page);
          },
          { page },
        );

        await ctx.step(
          "S09-C02-S04",
          "Undo still reverses a restore that skipped files",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Undo", exact: true })
              .click();
            await waitForFs(
              () => existsSync(tracked) && existsSync(untracked),
              "the undo to bring both added files back",
            );
            check(
              existsSync(tracked) &&
                existsSync(untracked) &&
                existsSync(skippedFile),
              "Undo must restore the worktree and keep the skipped file.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S09-C03",
      title: "A dirty worktree needs a confirmed force clean and reopens",
      tags: ["core", "git"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let workspaceId = "";
        const invalidState = [];
        page.on("response", (response) => {
          if (response.status() === 409) invalidState.push(response.url());
        });

        await ctx.step(
          "S09-C03-S01",
          "A dirty worktree offers Clean next to its changed files",
          async ({ check }) => {
            const started = await startWorktreeThread(
              page,
              projectId,
              "clean guard turn",
            );
            workspaceId = started.workspace.workspace_id;
            writeFileSync(
              path.join(started.path, "README.md"),
              "deliberately dirty\n",
            );
            await openReview(page, "diff");
            await page
              .locator('[data-rail-file="README.md"]')
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              await page
                .getByRole("button", { name: "Clean", exact: true })
                .isEnabled(),
              "An active worktree must offer Clean.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C03-S02",
          "Clean on a dirty worktree asks for a force confirmation",
          async ({ check }) => {
            // A running PTY independently blocks a clean, so the dirty guard is
            // the only thing under test here.
            await closeRunningPtySessions(page, workspaceId);
            await page
              .getByRole("button", { name: "Clean", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: /Force clean workspace/i,
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              ((await dialog.textContent()) ?? "").includes(
                "normal clean refuses",
              ),
              "The dialog must explain why the clean needs forcing.",
            );
            await dialog
              .getByRole("button", { name: "Force clean", exact: true })
              .click();
            await waitForBodyText(page, "cleaned", DEFAULT_TIMEOUT);
            check(
              ((await page.textContent("body")) ?? "").includes("cleaned"),
              "The cleaned workspace must be reported.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C03-S03",
          "The cleaned checkout is read-only but keeps its history",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Restore files", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await page
                .getByRole("button", { name: "Restore files", exact: true })
                .isDisabled(),
              "A cleaned workspace must disable file restores.",
            );
            check(
              await page
                .getByRole("button", {
                  name: "Restore conversation only",
                  exact: true,
                })
                .isEnabled(),
              "Conversation-only rollback must stay available.",
            );
            check(
              await page
                .getByRole("button", { name: "Reopen", exact: true })
                .isEnabled(),
              "A cleaned worktree on a reopening host must offer Reopen.",
            );
            await page.waitForFunction(
              () =>
                (document.body?.textContent ?? "").includes(
                  "This cleaned workspace reopens on the next message.",
                ),
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await page.waitForFunction(
              () => {
                const text = document.body?.textContent ?? "";
                return (
                  document.querySelector('select[aria-label="Checkpoint"]') !==
                    null ||
                  text.includes("No checkpoints are available") ||
                  text.includes("No changes in this workspace.")
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const select = page.getByLabel("Checkpoint");
            if (await select.isVisible().catch(() => false)) {
              await select.selectOption({ index: 0 });
            }
            await page.waitForFunction(
              () =>
                document.querySelector('section[aria-label^="Diff for "]') !==
                  null ||
                (document.body?.textContent ?? "").includes(
                  "No checkpoints are available",
                ) ||
                (document.body?.textContent ?? "").includes(
                  "No changes in this workspace.",
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              invalidState.length === 0,
              `The cleaned checkpoint history produced 409s: ${invalidState.join(", ")}`,
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C03-S04",
          "Reopen restores the writable isolated checkout",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Reopen", exact: true })
              .click();
            await page.waitForFunction(
              () => {
                const buttons = Array.from(document.querySelectorAll("button"));
                const restore = buttons.find(
                  (button) => button.textContent?.trim() === "Restore",
                );
                return restore !== undefined && !restore.disabled;
              },
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            check(
              await page
                .getByRole("button", { name: "Restore", exact: true })
                .isEnabled(),
              "A reopened worktree must restore its file-restore action.",
            );
            check(
              await page
                .getByRole("button", { name: "Reopen", exact: true })
                .isDisabled(),
              "A reopened worktree no longer offers Reopen.",
            );
            check(
              invalidState.length === 0,
              `Reopening produced 409s: ${invalidState.join(", ")}`,
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S09-C04",
      title:
        "A fork divider links both conversations and capability guards hold",
      tags: ["core", "git"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let sourceId = "";
        let forkId = "";

        await ctx.step(
          "S09-C04-S01",
          "A completed main-workspace conversation is forkable",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            await createThreadThroughUi(page);
            await selectCodexModel(page);
            const before = await helloCount(page);
            await submitViaForm(page, "fork seed turn");
            await waitHello(page, before + 1);
            await waitForThreadIdle(page);
            const thread = await waitForNewThread(page, projectId, known);
            sourceId = thread.thread_id;
            const workspaces = await workspacesOf(page, projectId);
            const workspace = workspaces.find(
              (row) => row.workspace_id === thread.workspace_id,
            );
            check(workspace, "The source conversation must bind a workspace.");
            check(
              workspace.kind === "main",
              `A fork needs the shared main checkout, saw ${workspace.kind}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C04-S02",
          "The hosted fork writes a source-side divider",
          async ({ check }) => {
            // The workbench exposes no fork control, so the public command is
            // the only entry point; the divider it writes is the UI under test.
            // `thread_fork` answers with the bare thread DTO rather than a
            // receipt envelope, so the raw frame is read directly.
            const forked = await rawRpc(page, "thread_fork", {
              thread_id: sourceId,
            });
            forkId =
              typeof forked?.thread_id === "string" ? forked.thread_id : "";
            check(
              forkId.length > 0,
              `thread_fork must return the forked conversation: ${JSON.stringify(forked)}`,
            );
            check(
              (forked?.title ?? "").includes("(fork)"),
              `The fork must be titled after its source: ${forked?.title}`,
            );
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${sourceId}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.click();
            await page
              .getByRole("button", { name: "Open fork", exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              ((await page.textContent("body")) ?? "").includes(
                "Conversation forked to",
              ),
              "The divider must name the fork it produced.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C04-S03",
          "Open fork jumps to the forked conversation",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Open fork", exact: true })
              .click();
            await page.waitForFunction(
              (id) =>
                document
                  .querySelector(`[data-thread-card][data-thread-id="${id}"]`)
                  ?.getAttribute("aria-current") === "true",
              forkId,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator(`[data-thread-card][data-thread-id="${forkId}"]`)
                .getAttribute("aria-current")) === "true",
              "Opening the fork must select its conversation.",
            );
            check(
              (
                (await page
                  .getByRole("button", { name: "Rename thread" })
                  .textContent()) ?? ""
              ).includes("(fork)"),
              "The workspace header must name the forked conversation.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C04-S04",
          "A shared main checkout disables the worktree actions",
          async ({ check }) => {
            const card = page.locator(
              `[data-thread-card][data-thread-id="${sourceId}"] > button`,
            );
            await card.click();
            await openReview(page, "diff");
            await page
              .getByRole("button", { name: "Restore files", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await page
                .getByRole("button", { name: "Restore files", exact: true })
                .isDisabled(),
              "A shared main checkout must disable file restores.",
            );
            check(
              await page
                .getByRole("button", { name: "Merge", exact: true })
                .isDisabled(),
              "Merge must be disabled on main.",
            );
            check(
              await page
                .getByRole("button", { name: "Clean", exact: true })
                .isDisabled(),
              "Clean must be disabled on main.",
            );
            check(
              await page
                .getByRole("button", {
                  name: "Restore conversation only",
                  exact: true,
                })
                .isEnabled(),
              "Conversation-only rollback stays available on main.",
            );
          },
          { page },
        );

        await ctx.step(
          "S09-C04-S05",
          "A non-Git project reports its capability gap",
          async ({ check }) => {
            await ensureProject(ctx, page, {
              name: "e2e-plain",
              root: ctx.sandbox.plainRoot,
            });
            await selectProject(page, "e2e-plain");
            await createThreadThroughUi(page);
            await selectCodexModel(page);
            const before = await helloCount(page);
            await submitViaForm(page, "plain project turn");
            await waitHello(page, before + 1);
            await openReview(page, "diff");
            // A non-Git checkout keeps the reported `main` workspace kind, so the
            // capability gap surfaces as the failed diff read ("Git is
            // unavailable…"); the pre-kind notice is accepted too.
            await waitForBodyText(
              page,
              /not a Git checkout|Git is unavailable/i,
            );
            check(
              await page
                .getByRole("button", { name: "Merge", exact: true })
                .isDisabled(),
              "Merge must be disabled without Git.",
            );
            check(
              await page
                .getByRole("button", { name: "Clean", exact: true })
                .isDisabled(),
              "Clean must be disabled without Git.",
            );
            check(
              await page
                .getByRole("button", { name: "Restore files", exact: true })
                .isDisabled(),
              "File restore must be disabled without Git.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
