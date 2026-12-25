// S02 — Projects and e2e-repo.
//
// Registers the sandbox repositories through the real Add Project surfaces: the
// remote directory browser for `e2e-repo`, the manual local-folder path for
// `e2e-plain`, and the composer's own New Project entry. The remote-browser
// walk is local to this file because the shared helper starts from the host
// home while the sandbox repository is a sibling of it.

import { mkdirSync, realpathSync } from "node:fs";
import path from "node:path";
import {
  createProjectThroughUi,
  createThreadViaRpc,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  helloCount,
  LONG_TIMEOUT,
  navigateRemoteDirectory,
  newThreadButton,
  openExistingProjectDialog,
  openSettingsCategory,
  openWorkbench,
  projectByName,
  projectFolder,
  projectGroupCards,
  selectCodexModel,
  selectProject,
  setAutoWorktree,
  submitViaForm,
  waitHello,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

/** Leaves a thread detail view for the composer draft with its context bar. */
async function ensureDraftView(page) {
  if ((await page.locator('button[aria-label="Project"]').count()) === 0) {
    await newThreadButton(page).click();
    const picker = page.getByRole("dialog", { name: "Choose project" });
    if (await picker.isVisible().catch(() => false)) {
      await picker
        .getByRole("option")
        .filter({ hasText: /^No Project/ })
        .first()
        .click();
    }
  }
}

/** Registers one directory through the dialog's remote directory browser. */
async function registerThroughRemoteBrowser(page) {
  const dialog = await openExistingProjectDialog(page);
  await dialog.getByRole("button", { name: "Browse", exact: true }).click();
  const browser = page.locator('section[aria-label="Remote directories"]');
  await browser.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return { dialog, browser };
}

export default defineSuite({
  id: "S02",
  title: "Projects and e2e-repo",
  description:
    "Registers the sandbox repositories, filters the grouped sidebar and drives the project lifecycle controls.",
  feature: "src/features/projects",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S02-C01",
      title: "e2e-repo registers through the remote directory browser",
      tags: ["core", "projects"],
      async run(ctx) {
        const page = await openWorkbench(ctx);
        const repoRoot = ctx.sandbox.repoRoot;
        const projectsRoot = ctx.sandbox.projectsRoot;
        const canonicalRoot = realpathSync(repoRoot);
        let dialog = null;

        await ctx.step(
          "S02-C01-S01",
          "Browse opens on the host home directory",
          async ({ page: target, check }) => {
            const opened = await registerThroughRemoteBrowser(target);
            dialog = opened.dialog;
            const browser = opened.browser;
            const status = browser.getByRole("status");
            const expectedHome = realpathSync(ctx.sandbox.home);
            await status
              .filter({ hasText: expectedHome })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              ((await status.textContent()) ?? "").trim() === expectedHome,
              `The directory browser must open on the host home ${expectedHome}.`,
            );
            await browser
              .getByRole("button", { name: "Up", exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S02-C01-S02",
          "Browsing into e2e-repo selects its canonical path",
          async ({ page: target, check }) => {
            const browser = target.locator(
              'section[aria-label="Remote directories"]',
            );
            await browser
              .getByRole("button", { name: "Up", exact: true })
              .click();
            await navigateRemoteDirectory(target, path.basename(projectsRoot));
            await navigateRemoteDirectory(target, path.basename(repoRoot));
            await target
              .getByRole("button", { name: "Select this folder" })
              .click();
            const selected = await dialog
              .locator("#add-project-path")
              .inputValue();
            check(
              selected === canonicalRoot,
              `The browser selected ${selected} instead of the canonical ${canonicalRoot}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S02-C01-S03",
          "Creating the project persists the canonical root and main branch",
          async ({ page: target, check }) => {
            await dialog
              .getByRole("button", { name: "Create project", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            // Empty projects stay hidden in the sidebar until they have a
            // conversation; the composer selection proves registration.
            await target.waitForFunction(
              () =>
                document
                  .querySelector('button[aria-label="Project"]')
                  ?.textContent?.trim() === "e2e-repo",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const project = await projectByName(target, "e2e-repo");
            check(Boolean(project), "e2e-repo was not persisted.");
            check(
              project.root_path === canonicalRoot,
              `root_path ${project.root_path} is not the canonical ${canonicalRoot}.`,
            );
            check(
              project.default_branch === "main",
              `e2e-repo default branch must be main, saw ${project.default_branch}.`,
            );
            ctx.state.projects.set("e2e-repo", project);
          },
          { page },
        );
      },
    }),

    defineCase({
      id: "S02-C02",
      title:
        "e2e-plain registration, project filter and the hidden No Project space",
      tags: ["core", "projects"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);

        await ctx.step(
          "S02-C02-S01",
          "e2e-plain registers from its local folder path",
          async ({ page: target, check }) => {
            await createProjectThroughUi(
              target,
              "e2e-plain",
              ctx.sandbox.plainRoot,
            );
            const project = await projectByName(target, "e2e-plain");
            const repoProject = await projectByName(target, "e2e-repo");
            await createThreadViaRpc(
              target,
              repoProject.project_id,
              "S02 filter repo seed",
            );
            await createThreadViaRpc(
              target,
              project.project_id,
              "S02 filter plain seed",
            );
            await target.reload({ waitUntil: "networkidle" });
            await projectFolder(target, "e2e-plain").waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(Boolean(project), "e2e-plain was not persisted.");
            check(
              project.root_path === realpathSync(ctx.sandbox.plainRoot),
              `e2e-plain root ${project.root_path} is not canonical.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S02-C02-S02",
          "The project filter narrows groups while Archived stays fixed",
          async ({ page: target, check }) => {
            await target
              .getByRole("button", { name: "Project filter", exact: true })
              .click();
            const filter = target.getByRole("dialog", {
              name: "Project filter",
            });
            await filter.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await filter
              .getByRole("button", { name: /e2e-plain/ })
              .first()
              .click();
            await target.waitForFunction(
              () =>
                !Array.from(
                  document.querySelectorAll("[data-folder-header]"),
                ).some(
                  (header) => header.getAttribute("aria-label") === "e2e-repo",
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await projectGroupCards(target, "e2e-repo").count()) === 0,
              "The project filter left e2e-repo in the sidebar.",
            );
            check(
              (await projectFolder(target, "e2e-plain").count()) === 1,
              "The project filter must keep e2e-plain visible.",
            );
            check(
              (await target
                .locator('section[aria-label="Archived"]')
                .count()) === 1,
              "The Archived footer must stay fixed while the filter is active.",
            );
            await filter
              .getByRole("button", { name: "All projects", exact: true })
              .click();
            await target.waitForFunction(
              () =>
                ["e2e-plain", "e2e-repo"].every((name) =>
                  Array.from(
                    document.querySelectorAll("[data-folder-header]"),
                  ).some(
                    (header) => header.getAttribute("aria-label") === name,
                  ),
                ),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await target.keyboard.press("Escape");
            await filter.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S02-C02-S03",
          "A hidden No Project thread hides the review and branch controls",
          async ({ page: target, check }) => {
            await ensureDraftView(target);
            await target
              .getByRole("button", { name: "Project", exact: true })
              .click();
            await target
              .getByRole("listbox", { name: "Projects" })
              .getByRole("option")
              .filter({ hasText: /^No Project/ })
              .first()
              .click();
            await target.waitForFunction(
              () =>
                document
                  .querySelector('button[aria-label="Project"]')
                  ?.textContent?.includes("No Project") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const textbox = target.getByRole("textbox", { name: "Message" });
            await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await selectCodexModel(target);
            const before = await helloCount(target);
            await submitViaForm(target, "hello no project");
            await waitHello(target, before + 1);
            const header = target.locator(
              '[data-folder-header][aria-label="No Project"]',
            );
            await header.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const rows = header
              .locator("xpath=ancestor::li[1]")
              .locator("[data-thread-card]");
            check(
              (await rows.count()) >= 1,
              "The No Project thread is not listed in its project group.",
            );
            check(
              !((await rows.first().textContent()) ?? "").includes(
                "No Project",
              ),
              "A project-grouped row must not repeat its project name.",
            );
            check(
              (await target
                .locator("[data-folder-header]")
                .last()
                .getAttribute("aria-label")) === "No Project",
              "No Project must sort after every visible project.",
            );
            check(
              (await target
                .getByRole("button", { name: "Review", exact: true })
                .count()) === 0,
              "The Review control is still present on a No Project thread.",
            );
            check(
              (await target
                .getByRole("button", { name: "Branch", exact: true })
                .count()) === 0,
              "The Branch control is still present on a No Project thread.",
            );
          },
          { page },
        );
      },
    }),

    defineCase({
      id: "S02-C03",
      title: "Composer project registration, project actions and auto worktree",
      tags: ["projects", "settings"],
      async run(ctx) {
        const host = ctx.sandbox.primaryHost;
        const page = await ensureBaseline(ctx);
        const composerRoot = path.join(
          ctx.sandbox.projectsRoot,
          "composer-project",
        );
        mkdirSync(composerRoot, { recursive: true });

        await ctx.step(
          "S02-C03-S01",
          "The composer's Project control registers a directory in place",
          async ({ page: target, check }) => {
            await ensureDraftView(target);
            await target
              .getByRole("button", { name: "Project", exact: true })
              .click();
            await target
              .getByRole("listbox", { name: "Projects" })
              .getByRole("option")
              .filter({ hasText: /New project/i })
              .first()
              .click();
            const dialog = target.getByRole("dialog", { name: "Add project" });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await dialog
              .getByRole("option", { name: "Local folder", exact: true })
              .click();
            await dialog.locator("#add-project-path").fill(composerRoot);
            await dialog
              .getByRole("button", { name: "Create project", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await target.waitForFunction(
              () =>
                document
                  .querySelector('button[aria-label="Project"]')
                  ?.textContent?.includes("composer-project") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const project = await projectByName(target, "composer-project");
            check(Boolean(project), "The composer project was not persisted.");
            check(
              project.root_path === realpathSync(composerRoot),
              `composer-project root ${project.root_path} is not canonical.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S02-C03-S02",
          "A thread row copies its project path onto the clipboard",
          async ({ page: target, check }) => {
            await target
              .context()
              .grantPermissions(["clipboard-read", "clipboard-write"], {
                origin: host.baseUrl,
              });
            await target.bringToFront();
            const project = await projectByName(target, "composer-project");
            const thread = await createThreadViaRpc(
              target,
              project.project_id,
              "S02 copy path seed",
            );
            await target.reload({ waitUntil: "networkidle" });
            await selectProject(target, "composer-project");
            const card = target.locator(
              `[data-thread-card][data-thread-id="${thread.thread_id}"]`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.hover();
            await card
              .getByRole("button", { name: "Thread actions", exact: true })
              .click();
            await target
              .getByRole("menuitem", { name: "Copy", exact: true })
              .click();
            await target
              .getByRole("menuitem", { name: "Project path", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await target
              .getByRole("menuitem", { name: "Project path", exact: true })
              .click();
            const copied = await target.evaluate(() =>
              navigator.clipboard.readText(),
            );
            check(
              copied === realpathSync(composerRoot),
              `Copy Project path put "${copied}" on the clipboard.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S02-C03-S03",
          "Project actions copy the name and focus the project settings card",
          async ({ page: target, check }) => {
            const projectId = (await projectByName(target, "composer-project"))
              .project_id;
            const header = projectFolder(target, "composer-project");
            const revealControls = async () => {
              await target.mouse.move(900, 420);
              await header.hover();
              await target.waitForFunction(
                (id) => {
                  const header = document.querySelector(
                    `[data-folder-header][data-project-id="${id}"]`,
                  );
                  const controls = header?.parentElement?.querySelector(
                    '[aria-label="Project actions"]',
                  )?.parentElement;
                  return (
                    controls !== null &&
                    controls !== undefined &&
                    getComputedStyle(controls).opacity === "1"
                  );
                },
                projectId,
                { timeout: DEFAULT_TIMEOUT },
              );
            };
            await revealControls();
            await header
              .locator("xpath=..")
              .getByRole("button", { name: "Project actions", exact: true })
              .click();
            await target
              .getByRole("menuitem", { name: "Copy Project Name", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await target
                .getByRole("menuitem", {
                  name: "Reveal in Finder",
                  exact: true,
                })
                .count()) === 0,
              "A browser host must not offer Reveal in Finder.",
            );
            await target
              .getByRole("menuitem", { name: "Copy Project Name", exact: true })
              .click();
            const copied = await target.evaluate(() =>
              navigator.clipboard.readText(),
            );
            check(
              copied === "composer-project",
              `Copy Project Name copied "${copied}".`,
            );
            await revealControls();
            await header
              .locator("xpath=..")
              .getByRole("button", { name: "Project actions", exact: true })
              .click();
            await target
              .getByRole("menuitem", { name: "Project Settings", exact: true })
              .click();
            const settings = target.getByRole("dialog", { name: "Settings" });
            await settings.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await target.waitForFunction(
              (id) =>
                document.activeElement?.getAttribute("data-project-card") ===
                id,
              projectId,
              { timeout: DEFAULT_TIMEOUT },
            );
            await settings
              .getByRole("button", { name: "Close settings" })
              .click();
            await settings.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );

        await ctx.step(
          "S02-C03-S04",
          "The Auto worktree checkbox survives Settings reopen and reload",
          async ({ page: target, check }) => {
            await setAutoWorktree(target, "e2e-repo", true);
            await target.reload({ waitUntil: "networkidle" });
            await target
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const settings = await openSettingsCategory(target, "Projects");
            const checkbox = settings.getByRole("checkbox", {
              name: "Auto worktree for e2e-repo",
              exact: true,
            });
            await checkbox.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await checkbox.isChecked(),
              "Auto worktree did not stay checked after reload.",
            );
            await settings
              .getByRole("button", { name: "Close settings" })
              .click();
            await settings.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await setAutoWorktree(target, "e2e-repo", false);
          },
          { page },
        );
      },
    }),
  ],
});
