import { realpathSync } from "node:fs";

import {
  acceptedCommandData,
  apiJson,
  cardByTitle,
  createThreadViaRpc,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  helloCount,
  LONG_TIMEOUT,
  selectCodexModel,
  submitViaForm,
  waitForBodyText,
  waitForThreadIdle,
  waitHello,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const PROJECT = "e2e-repo";

/** Id of the baseline project created by `ensureBaseline`. */
function projectIdOf(ctx) {
  const project = ctx.state.projects.get(PROJECT);
  if (!project) throw new Error("The baseline project is missing.");
  return project.project_id;
}

/** One thread card scoped to the e2e-repo project group. */
function groupCard(page, threadId) {
  return page
    .locator(`[data-folder-header][aria-label="${PROJECT}"]`)
    .locator("xpath=ancestor::li[1]")
    .locator(`[data-thread-card][data-thread-id="${threadId}"]`);
}

/** Any card, wherever it currently renders (project group or Archived). */
function cardById(page, threadId) {
  return page.locator(`[data-thread-card][data-thread-id="${threadId}"]`);
}

/** Reloads so freshly committed RPC rows hydrate into the sidebar. */
async function reloadWorkbench(page) {
  await page.reload({ waitUntil: "networkidle" });
  await page
    .getByRole("button", { name: "Search threads", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
}

/** Waits until the thread workspace heading names `title`. */
async function waitForHeading(page, title) {
  await page.waitForFunction(
    (expected) =>
      document
        .querySelector('section[aria-label="Thread workspace"] h1')
        ?.textContent?.trim() === expected,
    title,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Opens one card's overflow menu after hovering its row. */
async function openThreadActions(page, card) {
  await card.hover();
  await card
    .getByRole("button", { name: "Thread actions", exact: true })
    .click();
  const menu = page.getByRole("menu");
  await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return menu;
}

/** Reads the clipboard, retrying until the async write lands. */
async function clipboardText(page) {
  return page.evaluate(() => navigator.clipboard.readText());
}

/** Waits until the Archived section is expanded, then returns it. */
async function ensureArchivedExpanded(page) {
  const archived = page.locator('section[aria-label="Archived"]');
  await archived.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const header = archived.locator("button[aria-expanded]").first();
  if ((await header.getAttribute("aria-expanded")) !== "true") {
    await header.click();
  }
  await page.waitForFunction(
    () =>
      document
        .querySelector('section[aria-label="Archived"] button[aria-expanded]')
        ?.getAttribute("aria-expanded") === "true",
    undefined,
    { timeout: DEFAULT_TIMEOUT },
  );
  return archived;
}

/** Archived-section header y coordinate, used to prove pagination anchors. */
async function archivedHeaderY(archived) {
  return archived.evaluate((section) =>
    Math.round(
      section.querySelector("button[aria-expanded]").getBoundingClientRect().y,
    ),
  );
}

/** Empties the host-wide archive so a 36-row pagination count is exact. */
async function clearArchived(page) {
  const archived = await apiJson(page, "/api/archived-threads");
  const rows = Array.isArray(archived) ? archived : archived.threads;
  for (const row of rows) {
    await acceptedCommandData(page, "thread_unarchive", {
      thread_id: row.thread_id,
    });
  }
}

export default defineSuite({
  id: "S10",
  title: "Thread lifecycle search archive",
  description:
    "Rename, copy, delete, pin/archive undo, archived pagination and the search dialog.",
  feature: "src/features/thread",
  cases: [
    defineCase({
      id: "S10-C01",
      title: "Rename, copy details and delete a thread",
      tags: ["core"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = projectIdOf(ctx);
        let renameId = null;
        let copyId = null;
        let deleteId = null;
        const renamedTitle = "S10 renamed thread";

        await ctx.step(
          "S10-C01-S01",
          "Seed three lifecycle threads",
          async ({ check }) => {
            const rename = await createThreadViaRpc(
              page,
              projectId,
              "S10 rename seed",
            );
            const copy = await createThreadViaRpc(
              page,
              projectId,
              "S10 copy seed",
            );
            const del = await createThreadViaRpc(
              page,
              projectId,
              "S10 delete seed",
            );
            renameId = rename.thread_id;
            copyId = copy.thread_id;
            deleteId = del.thread_id;
            await reloadWorkbench(page);
            await cardByTitle(page, "S10 rename seed").waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              typeof renameId === "string" && renameId.length > 0,
              "The rename seed returned no thread id.",
            );
            check(
              (await cardById(page, copyId).count()) === 1,
              "The copy seed is missing from the sidebar.",
            );
            check(
              (await cardById(page, deleteId).count()) === 1,
              "The delete seed is missing from the sidebar.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C01-S02",
          "Rename through the thread top bar",
          async ({ check }) => {
            const card = cardByTitle(page, "S10 rename seed");
            await card
              .getByRole("button", { name: "S10 rename seed", exact: true })
              .click();
            await waitForHeading(page, "S10 rename seed");
            await page
              .getByRole("button", { name: "Rename thread", exact: true })
              .click();
            const input = page.getByRole("textbox", { name: "Thread title" });
            await input.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await input.fill(renamedTitle);
            await input.press("Enter");
            await waitForHeading(page, renamedTitle);
            await cardByTitle(page, renamedTitle).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await cardById(page, renameId).getAttribute("aria-label")) ===
                renamedTitle,
              "The sidebar card did not follow the top-bar rename.",
            );
            check(
              (
                (await page
                  .locator('section[aria-label="Thread workspace"] h1')
                  .textContent()) ?? ""
              ).includes(renamedTitle),
              "The top bar did not show the renamed title.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C01-S03",
          "Copy thread and project identifiers",
          async ({ check }) => {
            const origin = ctx.sandbox.primaryHost.baseUrl;
            await page
              .context()
              .grantPermissions(["clipboard-read", "clipboard-write"], {
                origin,
              });
            await page.bringToFront();
            const card = cardById(page, copyId);
            const title = await card.getAttribute("aria-label");
            const expectations = [
              ["Thread name", title],
              ["Thread ID", copyId],
              ["Project name", PROJECT],
              ["Project path", realpathSync(ctx.sandbox.repoRoot)],
            ];
            for (const [label, expected] of expectations) {
              await card
                .getByRole("button", { name: title, exact: true })
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              await openThreadActions(page, card);
              await page
                .getByRole("menuitem", { name: "Copy", exact: true })
                .click();
              const option = page.getByRole("menuitem", {
                name: label,
                exact: true,
              });
              await option.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await option.click();
              await page.waitForFunction(
                (want) =>
                  navigator.clipboard.readText().then((t) => t === want),
                expected,
                { timeout: DEFAULT_TIMEOUT },
              );
              const copied = await clipboardText(page);
              check(
                copied === expected,
                `Copy ${label} put "${copied}" instead of "${expected}".`,
              );
            }
          },
          { page },
        );

        await ctx.step(
          "S10-C01-S04",
          "Delete the selected thread behind a confirmation",
          async ({ check }) => {
            const card = cardById(page, deleteId);
            const title = await card.getAttribute("aria-label");
            await card
              .getByRole("button", { name: title, exact: true })
              .click();
            await waitForHeading(page, title);
            await openThreadActions(page, card);
            await page
              .getByRole("menuitem", { name: "Delete", exact: true })
              .click();
            const dialog = page.getByRole("dialog", { name: "Delete thread" });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await dialog
              .getByRole("button", { name: "Delete thread", exact: true })
              .click();
            await page.waitForFunction(
              (id) =>
                document.querySelector(
                  `[data-thread-card][data-thread-id="${id}"]`,
                ) === null,
              deleteId,
              { timeout: DEFAULT_TIMEOUT },
            );
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  '[data-thread-card][aria-current="true"]',
                ).length === 0,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const draft = page.getByText(
              `What should we build in ${PROJECT}?`,
              { exact: true },
            );
            await draft.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await draft.isVisible(),
              "Deleting the viewed thread did not return to its project New Thread draft.",
            );
            const projected = await apiJson(
              page,
              `/api/projects/${projectId}/threads`,
            );
            const rows = Array.isArray(projected)
              ? projected
              : projected.threads;
            check(
              !rows.some((thread) => thread.thread_id === deleteId),
              "The deleted thread is still listed by the host.",
            );
            check(
              (await cardById(page, deleteId).count()) === 0,
              "The deleted thread card is still mounted.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S10-C02",
      title: "Pin and archive revert through the undo notice",
      tags: ["core"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = projectIdOf(ctx);
        const pinTitle = "S10 pin seed";
        const archiveTitle = "S10 archive seed";
        let pinId = null;
        let archiveId = null;
        let pinnedSectionsBefore = 0;

        await ctx.step(
          "S10-C02-S01",
          "Seed the pin and archive threads",
          async ({ check }) => {
            const pin = await createThreadViaRpc(page, projectId, pinTitle);
            const archive = await createThreadViaRpc(
              page,
              projectId,
              archiveTitle,
            );
            pinId = pin.thread_id;
            archiveId = archive.thread_id;
            await reloadWorkbench(page);
            await cardById(page, pinId).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await cardById(page, archiveId).count()) === 1,
              "The archive seed is missing from the sidebar.",
            );
            pinnedSectionsBefore = await page
              .locator('section[aria-label="Pinned"]')
              .count();
          },
          { page },
        );

        await ctx.step(
          "S10-C02-S02",
          "Pin a thread into the Pinned section",
          async ({ check }) => {
            const card = cardById(page, pinId);
            await card.hover();
            await card
              .getByRole("button", { name: "Thread actions", exact: true })
              .click();
            const menu = page.getByRole("menu");
            await menu.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await menu
              .getByRole("menuitem", { name: "Pin", exact: true })
              .click();
            await page
              .locator(
                `[data-thread-card][aria-label=${JSON.stringify(pinTitle)}][data-pinned="true"]`,
              )
              .waitFor({ state: "attached", timeout: DEFAULT_TIMEOUT });
            const pinnedSection = page.locator('section[aria-label="Pinned"]');
            await pinnedSection.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await pinnedSection
                .locator(`[data-thread-card][data-thread-id="${pinId}"]`)
                .count()) === 1,
              "The pinned row is not inside the Pinned section.",
            );
            const notice = page.locator(
              'aside[aria-label="Projects"] [role="status"]',
            );
            await notice.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              /pinned 1 thread/i.test((await notice.textContent()) ?? ""),
              "The undo notice did not report the pin.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C02-S03",
          "Undo the pin so the row returns to its project",
          async ({ check }) => {
            await page.keyboard.press("Control+z");
            await page.waitForFunction(
              (id) => {
                const card = document.querySelector(
                  `[data-thread-card][data-thread-id="${id}"]`,
                );
                return (
                  card !== null && card.getAttribute("data-pinned") !== "true"
                );
              },
              pinId,
              { timeout: DEFAULT_TIMEOUT },
            );
            await groupCard(page, pinId).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await page
                .locator('section[aria-label="Pinned"]')
                .locator(`[data-thread-card][data-thread-id="${pinId}"]`)
                .count()) === 0,
              "The undone pin stayed inside the Pinned section.",
            );
            check(
              (await page.locator('section[aria-label="Pinned"]').count()) ===
                pinnedSectionsBefore,
              "Undoing the pin did not remove the section it created.",
            );
            await page
              .locator('aside[aria-label="Projects"] [role="status"]')
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S10-C02-S04",
          "Archive a thread into the Archived section",
          async ({ check }) => {
            // Expand Archived before archiving so the transient undo card does
            // not intercept the header click while it overlays the sidebar.
            await ensureArchivedExpanded(page);
            const card = cardById(page, archiveId);
            // Focus the hover-revealed action first so the row keeps its
            // overlay interactive even if Playwright scrolls it into view.
            const archiveButton = card.getByRole("button", {
              name: "Archive thread",
              exact: true,
            });
            await archiveButton.focus();
            await archiveButton.click();
            const archived = await ensureArchivedExpanded(page);
            await archived
              .locator(`[data-thread-card][data-thread-id="${archiveId}"]`)
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              (id) => {
                const folder = document
                  .querySelector('[data-folder-header][aria-label="e2e-repo"]')
                  ?.closest("li");
                return (
                  folder?.querySelector(
                    `[data-thread-card][data-thread-id="${id}"]`,
                  ) === null
                );
              },
              archiveId,
              { timeout: DEFAULT_TIMEOUT },
            );
            const notice = page.locator(
              'aside[aria-label="Projects"] [role="status"]',
            );
            await notice.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              /archived 1 thread/i.test((await notice.textContent()) ?? ""),
              "The undo notice did not report the archive.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C02-S05",
          "Undo the archive so the row returns to its project",
          async ({ check }) => {
            await page.keyboard.press("Control+z");
            await page.waitForFunction(
              (id) =>
                document.querySelector(
                  `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
                ) === null,
              archiveId,
              { timeout: DEFAULT_TIMEOUT },
            );
            await groupCard(page, archiveId).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await groupCard(page, archiveId).count()) === 1,
              "The undone archive did not return to its project group.",
            );
            await page
              .locator('aside[aria-label="Projects"] [role="status"]')
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S10-C03",
      title: "Archived pagination and archived-row actions",
      tags: ["archive"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = projectIdOf(ctx);
        const seeded = [];
        const rowTitle = (index) => `S10 archived row ${index}`;

        await ctx.step(
          "S10-C03-S01",
          "Seed 36 archived rows and reveal the first ten",
          async ({ check }) => {
            await clearArchived(page);
            for (let index = 1; index <= 36; index += 1) {
              const thread = await createThreadViaRpc(
                page,
                projectId,
                rowTitle(index),
              );
              await acceptedCommandData(page, "thread_archive", {
                thread_id: thread.thread_id,
              });
              seeded.push({ id: thread.thread_id, title: rowTitle(index) });
            }
            check(
              seeded.length === 36,
              `Seeded ${seeded.length} archived rows instead of 36.`,
            );
            await reloadWorkbench(page);
            const archived = page.locator('section[aria-label="Archived"]');
            await archived.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Archived"] button[aria-expanded]',
                  )
                  ?.textContent?.includes("36") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await ensureArchivedExpanded(page);
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Archived"] [data-thread-card]',
                ).length === 10,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await archived.locator("[data-thread-card]").count()) === 10,
              "Archived must reveal ten rows before Show more.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C03-S02",
          "Page through 35 and 36 rows and keep the header anchored",
          async ({ check }) => {
            const archived = page.locator('section[aria-label="Archived"]');
            const anchored = await archivedHeaderY(archived);
            const showMore = archived.getByRole("button", {
              name: "Show more",
            });
            await showMore.waitFor({
              state: "attached",
              timeout: DEFAULT_TIMEOUT,
            });
            // Trigger the pagination without Playwright scrolling the outer
            // sidebar to expose the inner list's bottom control.
            await showMore.evaluate((button) => button.click());
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Archived"] [data-thread-card]',
                ).length === 35,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              Math.abs((await archivedHeaderY(archived)) - anchored) <= 2,
              "Show more moved the Archived header.",
            );
            await archived
              .getByRole("button", { name: "Show more" })
              .evaluate((button) => button.click());
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Archived"] [data-thread-card]',
                ).length === 36,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const header = archived.locator("button[aria-expanded]").first();
            await header.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Archived"] button[aria-expanded]',
                  )
                  ?.getAttribute("aria-expanded") === "false",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await archived.locator("[data-thread-card]").count()) === 0,
              "Collapsing the Archived section left rows mounted.",
            );
            await header.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Archived"] button[aria-expanded]',
                  )
                  ?.getAttribute("aria-expanded") === "true" &&
                document.querySelectorAll(
                  'section[aria-label="Archived"] [data-thread-card]',
                ).length === 36,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              Math.abs((await archivedHeaderY(archived)) - anchored) <= 2,
              "Collapsing and expanding moved the Archived header.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C03-S03",
          "Unarchive and rename archived rows",
          async ({ check }) => {
            const archived = page.locator('section[aria-label="Archived"]');
            const [unarchive, rename] = seeded;
            await archived
              .locator(`[data-thread-card][data-thread-id="${unarchive.id}"]`)
              .hover();
            await archived
              .locator(`[data-thread-card][data-thread-id="${unarchive.id}"]`)
              .getByRole("button", { name: "Unarchive thread", exact: true })
              .click();
            await page.waitForFunction(
              (id) =>
                document.querySelector(
                  `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
                ) === null,
              unarchive.id,
              { timeout: DEFAULT_TIMEOUT },
            );
            await groupCard(page, unarchive.id).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await groupCard(page, unarchive.id).count()) === 1,
              "The unarchived row did not return to its project group.",
            );

            const renameCard = archived.locator(
              `[data-thread-card][data-thread-id="${rename.id}"]`,
            );
            await renameCard.hover();
            await renameCard
              .getByRole("button", { name: "Thread actions", exact: true })
              .click();
            await page
              .getByRole("menuitem", { name: "Rename", exact: true })
              .click();
            const input = renameCard.getByRole("textbox", {
              name: "Thread title",
            });
            await input.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const renamed = "S10 archived renamed";
            await input.fill(renamed);
            await input.press("Enter");
            await page.waitForFunction(
              ({ id, title }) =>
                document
                  .querySelector(
                    `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
                  )
                  ?.getAttribute("aria-label") === title,
              { id: rename.id, title: renamed },
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await renameCard.getAttribute("aria-label")) === renamed,
              "Renaming an archived row did not update its card.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C03-S04",
          "Copy and delete an archived row",
          async ({ check }) => {
            const archived = page.locator('section[aria-label="Archived"]');
            const target = seeded[2];
            const card = archived.locator(
              `[data-thread-card][data-thread-id="${target.id}"]`,
            );
            await page
              .context()
              .grantPermissions(["clipboard-read", "clipboard-write"], {
                origin: ctx.sandbox.primaryHost.baseUrl,
              });
            await page.bringToFront();
            await card.hover();
            await card
              .getByRole("button", { name: "Thread actions", exact: true })
              .click();
            await page
              .getByRole("menuitem", { name: "Copy", exact: true })
              .click();
            await page
              .getByRole("menuitem", { name: "Thread name", exact: true })
              .click();
            await page.waitForFunction(
              (want) => navigator.clipboard.readText().then((t) => t === want),
              target.title,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await clipboardText(page)) === target.title,
              "Copy Thread name from an archived row copied the wrong value.",
            );

            await card.hover();
            await card
              .getByRole("button", { name: "Thread actions", exact: true })
              .click();
            await page
              .getByRole("menuitem", { name: "Delete", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Delete thread",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await dialog
              .getByRole("button", { name: "Delete thread", exact: true })
              .click();
            await page.waitForFunction(
              (id) =>
                document.querySelector(
                  `section[aria-label="Archived"] [data-thread-card][data-thread-id="${id}"]`,
                ) === null,
              target.id,
              { timeout: DEFAULT_TIMEOUT },
            );
            const projected = await apiJson(page, "/api/archived-threads");
            const rows = Array.isArray(projected)
              ? projected
              : projected.threads;
            check(
              !rows.some((thread) => thread.thread_id === target.id),
              "The deleted archived thread is still listed by the host.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S10-C04",
      title: "Thread search, history navigation and sidebar toggle",
      tags: ["search"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = projectIdOf(ctx);
        const alphaTitle = "S10 search alpha";
        const bravoTitle = "S10 search bravo";
        const messageTitle = "S10 message thread";

        await ctx.step(
          "S10-C04-S01",
          "Seed searchable threads and a locked message thread",
          async ({ check }) => {
            await createThreadViaRpc(page, projectId, alphaTitle);
            await createThreadViaRpc(page, projectId, bravoTitle);
            const message = await createThreadViaRpc(
              page,
              projectId,
              messageTitle,
            );
            await acceptedCommandData(page, "thread_rename", {
              thread_id: message.thread_id,
              title: messageTitle,
            });
            await reloadWorkbench(page);
            await cardByTitle(page, alphaTitle).waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await cardByTitle(page, bravoTitle).count()) === 1,
              "The bravo search seed is missing.",
            );
            check(
              (await cardByTitle(page, messageTitle).count()) === 1,
              "The message seed is missing.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C04-S02",
          "Search titles and open the second match with the keyboard",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Search threads",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("searchbox", {
              name: "Search threads",
            });
            await input.fill("S10 search");
            const list = dialog.getByRole("listbox", {
              name: "Search results",
            });
            await list.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  '[role="dialog"] [role="listbox"][aria-label="Search results"] [role="option"]',
                ).length >= 2,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const selected = list.locator(
              '[role="option"][aria-selected="true"]',
            );
            const firstMatch = (
              (await selected.locator("span").first().textContent()) ?? ""
            ).trim();
            await input.press("ArrowDown");
            await page.waitForFunction(
              () => {
                const options = Array.from(
                  document.querySelectorAll(
                    '[role="dialog"] [role="listbox"][aria-label="Search results"] [role="option"]',
                  ),
                );
                return (
                  options[0]?.getAttribute("aria-selected") === "false" &&
                  options[1]?.getAttribute("aria-selected") === "true"
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const keyboardTitle = (
              (await selected.locator("span").first().textContent()) ?? ""
            ).trim();
            check(
              keyboardTitle.length > 0 && keyboardTitle !== firstMatch,
              "ArrowDown did not move the highlight to the second match.",
            );
            await input.press("Enter");
            await waitForHeading(page, keyboardTitle);
            await list.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            check(
              (
                (await page
                  .locator('section[aria-label="Thread workspace"] h1')
                  .textContent()) ?? ""
              ).includes(keyboardTitle),
              "Enter did not open the highlighted search result.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C04-S03",
          "Open a thread by its persisted message",
          async ({ check }) => {
            await cardByTitle(page, messageTitle)
              .getByRole("button", { name: messageTitle, exact: true })
              .click();
            await waitForHeading(page, messageTitle);
            await selectCodexModel(page);
            const before = await helloCount(page);
            await submitViaForm(page, "S10 needle payload");
            await waitForBodyText(page, "S10 needle payload");
            await waitHello(page, before + 1);
            await waitForThreadIdle(page);

            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Search threads",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("searchbox", {
              name: "Search threads",
            });
            await input.fill("S10 needle");
            const list = dialog.getByRole("listbox", {
              name: "Search results",
            });
            await list.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  '[role="dialog"] [role="listbox"][aria-label="Search results"] [data-match-kind="message"]',
                ).length >= 1,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const messageMatch = list.locator('[data-match-kind="message"]');
            const text = (await messageMatch.first().textContent()) ?? "";
            check(
              text.includes(messageTitle),
              "The message search did not report the persisted user message.",
            );
            await input.press("Enter");
            await waitForHeading(page, messageTitle);
            await list.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S10-C04-S04",
          "Clear the query with Escape before closing the dialog",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Search threads",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const input = dialog.getByRole("searchbox", {
              name: "Search threads",
            });
            await input.fill("S10");
            await dialog
              .getByRole("listbox", { name: "Search results" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await input.press("Escape");
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await input.inputValue()) === "",
              "The first Escape did not clear the active query.",
            );
            await input.press("Escape");
            await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            check(
              !(await dialog.isVisible()),
              "The second Escape did not close the search dialog.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C04-S05",
          "Walk back and forward with Alt+Arrow",
          async ({ check }) => {
            await cardByTitle(page, alphaTitle)
              .getByRole("button", { name: alphaTitle, exact: true })
              .click();
            await waitForHeading(page, alphaTitle);
            await cardByTitle(page, bravoTitle)
              .getByRole("button", { name: bravoTitle, exact: true })
              .click();
            await waitForHeading(page, bravoTitle);
            await page.keyboard.press("Alt+ArrowLeft");
            await waitForHeading(page, alphaTitle);
            check(
              (
                (await page
                  .locator('section[aria-label="Thread workspace"] h1')
                  .textContent()) ?? ""
              ).includes(alphaTitle),
              "Alt+ArrowLeft did not return to the previous thread.",
            );
            await page.keyboard.press("Alt+ArrowRight");
            await waitForHeading(page, bravoTitle);
            check(
              (
                (await page
                  .locator('section[aria-label="Thread workspace"] h1')
                  .textContent()) ?? ""
              ).includes(bravoTitle),
              "Alt+ArrowRight did not move forward to the next thread.",
            );
          },
          { page },
        );

        await ctx.step(
          "S10-C04-S06",
          "Collapse and restore the sidebar with Ctrl+B",
          async ({ check }) => {
            await page.keyboard.press("Control+b");
            await page
              .getByRole("button", { name: "Show sidebar" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", { name: "Collapse sidebar" })
                .count()) === 0,
              "Ctrl+B did not collapse the sidebar.",
            );
            await page.keyboard.press("Control+b");
            await page
              .getByRole("button", { name: "Collapse sidebar" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", { name: "Show sidebar" })
                .count()) === 0,
              "A second Ctrl+B did not restore the sidebar.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
