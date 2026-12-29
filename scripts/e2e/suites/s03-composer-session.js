// S03 — Composer and session.
//
// The composer cascade, the local branch picker, draft input behaviour (newline
// continuation, reload recovery, slash pills, attachments) and the Local
// Permissions popover. The cascade and branch assertions are ported from the
// proven pure-browser profile; the permission popover is driven through its
// current dialog contract (`button[aria-pressed]` rows) because the shared
// helper's menu-item roles predate that popover.

import { mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import {
  apiJson,
  cardByTitle,
  createProjectThroughUi,
  createThreadThroughUi,
  createThreadViaRpc,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  helloCount,
  LONG_TIMEOUT,
  newDraftThread,
  newThreadButton,
  projectByName,
  projectIdByName,
  projectThreads,
  readDownload,
  selectCodexModel,
  selectProject,
  submitViaForm,
  waitForNewThread,
  waitForThreadIdle,
  waitHello,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const LONG_MODEL =
  "GPT-6 Codex Max Preview (2026-11-15, long-context agentic reasoning build)";
const SKILL_TOKEN = "/e2e-skill";
const PNG_PIXEL = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==",
  "base64",
);

/** Reads the composer's visible text like its own serializer, mapping <br> to newlines. */
async function composerText(locator) {
  return locator.evaluate((element) => {
    let text = "";
    const visit = (node) => {
      for (const child of node.childNodes) {
        if (child.nodeType === 3) {
          text += child.data ?? "";
        } else if (child.nodeName === "BR") {
          if (child.hasAttribute("data-composer-placeholder")) continue;
          text += "\n";
        } else if (child.nodeType === 1) {
          if (child.tagName === "DIV" || child.tagName === "P") {
            if (text.length > 0 && !text.endsWith("\n")) text += "\n";
          }
          visit(child);
        }
      }
    };
    visit(element);
    if (
      element.childNodes.length === 1 &&
      element.firstChild?.nodeName === "BR"
    ) {
      return "";
    }
    return text;
  });
}

/** Writes a project-scoped Codex skill the / menu can list. */
function writeSkillProject(projectsRoot) {
  const root = path.join(projectsRoot, "skill-project");
  const skillDir = path.join(root, ".agents", "skills", "e2e-skill");
  mkdirSync(skillDir, { recursive: true });
  writeFileSync(
    path.join(skillDir, "SKILL.md"),
    [
      "---",
      "name: e2e-skill",
      "description: Deterministic /-menu skill for the browser E2E suites",
      "---",
      "",
      "Skill body used by the S03 composer case.",
      "",
    ].join("\n"),
  );
  return root;
}

/** Writes a legacy Codex prompt command that must never be discovered. */
function writeLegacyCodexPrompt(home) {
  const promptsDir = path.join(home, ".codex", "prompts");
  mkdirSync(promptsDir, { recursive: true });
  writeFileSync(
    path.join(promptsDir, "e2e-skill.md"),
    [
      "---",
      "description: Legacy Codex prompt command that must not be listed",
      "---",
      "",
      "Legacy prompt body used by the S03 composer case.",
      "",
    ].join("\n"),
  );
}

/** Reads the locator of the composer permission trigger. */
function permissionTrigger(page) {
  return page.getByRole("button", {
    name: "Local Permissions",
    exact: true,
  });
}

/** Opens the Local Permissions popover when it is closed. */
async function openPermissions(page) {
  const trigger = permissionTrigger(page);
  if ((await trigger.getAttribute("aria-expanded")) !== "true") {
    await trigger.click();
  }
  const dialog = page.getByRole("dialog", { name: "Permissions" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Closes the popover from its trigger and waits for it to unmount. */
async function closePermissions(page, dialog) {
  const trigger = permissionTrigger(page);
  if ((await trigger.getAttribute("aria-expanded")) === "true") {
    await trigger.click();
  }
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/** aria-label of the mode row the popover currently marks as effective. */
async function activePermission(page) {
  const dialog = await openPermissions(page);
  const pressed = dialog.locator('button[aria-pressed="true"]');
  const label = await pressed.first().getAttribute("aria-label");
  await closePermissions(page, dialog);
  return label;
}

/** Chooses one supported permission mode and waits for the popover to close. */
async function choosePermission(page, label) {
  const dialog = await openPermissions(page);
  await dialog.getByRole("button", { name: label, exact: true }).click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/** Worktree workspaces of one project through its HTTP projection. */
async function projectWorktrees(page, projectId) {
  const response = await apiJson(page, `/api/projects/${projectId}/workspaces`);
  const list = Array.isArray(response) ? response : response.workspaces;
  return list.filter((workspace) => workspace.kind === "worktree");
}

export default defineSuite({
  id: "S03",
  title: "Composer and session",
  description:
    "Agent/model/effort cascade, isolated worktree drafts, composer input primitives and local permissions.",
  feature: "src/features/thread",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S03-C01",
      title: "The agent, model and effort cascade holds one panel height",
      tags: ["composer"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        const trigger = page.locator("#composer-model");
        const agents = page.getByRole("listbox", { name: "Agents" });
        const models = page.getByRole("listbox", { name: "Models" });

        await ctx.step(
          "S03-C01-S01",
          "Hovering the agent rows never resizes the cascade panel",
          async ({ check }) => {
            await trigger.click();
            await agents.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (page.viewportSize()?.width ?? 0) >= 640,
              "The cascade stability check must run at desktop width.",
            );
            const panel = agents.locator("xpath=../..");
            const panelHeight = async () => {
              const box = await panel.boundingBox();
              check(Boolean(box), "The cascade panel has no bounding box.");
              return Math.round(box.height);
            };
            const atOpen = await panelHeight();
            await agents.getByRole("option", { name: /favorites/i }).hover();
            const overFavorites = await panelHeight();
            await agents
              .getByRole("option", { name: "Codex", exact: true })
              .hover();
            const overCodex = await panelHeight();
            check(
              atOpen === overFavorites && overFavorites === overCodex,
              `Cascade panel height changed across hovers: ${atOpen}/${overFavorites}/${overCodex}.`,
            );
          },
        );

        await ctx.step(
          "S03-C01-S02",
          "The long model row keeps its full label, title and active effort",
          async ({ check }) => {
            await agents
              .getByRole("option", { name: "Codex", exact: true })
              .click();
            const longModel = models.getByRole("option", {
              name: LONG_MODEL,
              exact: true,
            });
            await longModel.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              ((await longModel.textContent()) ?? "").includes(LONG_MODEL),
              "The long model row does not render its full label.",
            );
            check(
              (await longModel.getAttribute("title")) === LONG_MODEL,
              "The long model row does not expose its full label through title.",
            );
            await longModel.click();
            const triggerText = ((await trigger.textContent()) ?? "").trim();
            check(
              triggerText.includes(LONG_MODEL),
              "Selecting the long model did not reach the composer trigger.",
            );
            check(
              triggerText.includes("Medium"),
              "The merged trigger does not show the active effort label.",
            );
            check(
              (await page.locator("#composer-reasoning").count()) === 0,
              "The standalone thinking-effort control is still rendered.",
            );
            await page.keyboard.press("Escape");
            await agents
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
              .catch(() => undefined);
          },
        );

        await ctx.step(
          "S03-C01-S03",
          "The cascade keeps brand marks, a Favorites row and one labeled trigger",
          async ({ check }) => {
            if (!(await agents.isVisible())) await trigger.click();
            await agents.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await agents
                .getByRole("option", { name: /favorites/i })
                .count()) === 1,
              "The Agents column must keep one Favorites row.",
            );
            check(
              (await agents.locator('[data-agent-logo="codex"]').count()) >= 1,
              "The Agents column does not show the Codex brand mark.",
            );
            check(
              (await agents.locator('[data-agent-logo="claude"]').count()) >= 1,
              "The Agents column does not show the Claude brand mark.",
            );
            await agents
              .getByRole("option", { name: "Codex", exact: true })
              .click();
            await models
              .getByRole("option", { name: "GPT-6-Luna", exact: true })
              .click();
            const triggerText = ((await trigger.textContent()) ?? "").trim();
            check(
              triggerText.includes("GPT-6-Luna"),
              `The model trigger lost the selected model name: "${triggerText}".`,
            );
            check(
              !triggerText.includes("Codex"),
              `The model trigger repeats the provider name: "${triggerText}".`,
            );
            check(
              (await trigger.getByRole("img", { name: "Codex" }).count()) === 1,
              "The trigger does not expose a labeled Codex brand mark.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S03-C02",
      title: "Draft branch picker and isolated worktree threads",
      tags: ["composer", "git"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        await selectProject(page, "e2e-repo");
        const branchBaseline = new Set();
        const picker = page.getByRole("dialog", { name: "Branch picker" });

        await ctx.step(
          "S03-C02-S01",
          "The branch picker filters local branches and tags a worktree draft",
          async ({ check }) => {
            const projectId = await projectIdByName(page, "e2e-repo");
            for (const workspace of await projectWorktrees(page, projectId)) {
              branchBaseline.add(workspace.branch_name);
            }
            await page
              .getByRole("button", { name: "Branch", exact: true })
              .click();
            await picker.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const search = picker.getByRole("searchbox", {
              name: "Search branches",
            });
            await search.fill("main");
            const options = picker
              .getByRole("listbox", { name: "Branches" })
              .getByRole("option");
            await options.first().waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const matches = await options.allTextContents();
            check(
              matches.length === 1 && matches[0].includes("main"),
              `Searching "main" did not narrow the branch list: ${matches.join(", ")}`,
            );
            await search.fill("no-such-branch");
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  '[role="dialog"][aria-label="Branch picker"] [role="listbox"][aria-label="Branches"] [role="option"]',
                ).length === 0,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await search.fill("");
            await options.first().waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await picker
              .getByRole("menuitemcheckbox", {
                name: "Start in a New Isolated Worktree",
                exact: true,
              })
              .click();
            await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            await page
              .locator('[data-testid="draft-worktree-tag"]')
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByRole("button", {
                  name: "Start in New Worktree",
                  exact: true,
                })
                .count()) === 1,
              "A worktree draft must relabel its send control.",
            );
          },
        );

        await ctx.step(
          "S03-C02-S02",
          "The first worktree draft commits one isolated workspace",
          async ({ check }) => {
            await selectCodexModel(page);
            await submitViaForm(page, "worktree alpha probe");
            await page.waitForFunction(
              () => {
                const text =
                  document.querySelector(
                    'section[aria-label="Thread workspace"]',
                  )?.textContent ?? "";
                return (
                  text.includes("worktree alpha probe") &&
                  text.includes("hello from fake")
                );
              },
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);
            const projectId = await projectIdByName(page, "e2e-repo");
            const worktrees = await projectWorktrees(page, projectId);
            check(
              worktrees.length === branchBaseline.size + 1,
              `Expected one new worktree, saw ${worktrees.length - branchBaseline.size}.`,
            );
            const created = worktrees.filter(
              (workspace) => !branchBaseline.has(workspace.branch_name),
            );
            check(
              created.length === 1 &&
                /^(?:fix|feature|refactor|docs|test|chore|other)\/[a-z0-9]+(?:-[a-z0-9]+){0,3}$/.test(
                  created[0].branch_name,
                ),
              `Unexpected worktree branch: ${created.map((workspace) => workspace.branch_name).join(", ")}`,
            );
          },
        );

        await ctx.step(
          "S03-C02-S03",
          "A second worktree thread gets a distinct branch and directory",
          async ({ check }) => {
            await newThreadButton(page).click();
            const picker = page.getByRole("dialog", { name: "Choose project" });
            if (await picker.isVisible().catch(() => false)) {
              await picker
                .getByRole("option")
                .filter({ hasText: /e2e-repo/ })
                .first()
                .click();
            }
            await createThreadThroughUi(page, "worktree");
            await selectCodexModel(page);
            await submitViaForm(page, "worktree beta probe");
            await page.waitForFunction(
              () => {
                const text =
                  document.querySelector(
                    'section[aria-label="Thread workspace"]',
                  )?.textContent ?? "";
                return (
                  text.includes("worktree beta probe") &&
                  text.includes("hello from fake")
                );
              },
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);
            const projectId = await projectIdByName(page, "e2e-repo");
            const worktrees = await projectWorktrees(page, projectId);
            const created = worktrees.filter(
              (workspace) => !branchBaseline.has(workspace.branch_name),
            );
            check(
              created.length === 2,
              `Expected two new worktrees, saw ${created.length}.`,
            );
            check(
              created.every((workspace) =>
                /^(?:fix|feature|refactor|docs|test|chore|other)\/[a-z0-9]+(?:-[a-z0-9]+){0,3}$/.test(
                  workspace.branch_name,
                ),
              ),
              `Unexpected worktree branches: ${created.map((workspace) => workspace.branch_name).join(", ")}`,
            );
            check(
              new Set(created.map((workspace) => workspace.branch_name))
                .size === 2,
              "Worktree branches collided.",
            );
            check(
              new Set(created.map((workspace) => workspace.worktree_path))
                .size === 2,
              "Worktree directories collided.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S03-C03",
      title:
        "Composer newline continuation, draft recovery, slash pills and attachments",
      tags: ["composer", "attachments"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const skillRoot = writeSkillProject(ctx.sandbox.projectsRoot);
        writeLegacyCodexPrompt(ctx.sandbox.home);
        await createProjectThroughUi(page, "skill-project", skillRoot);
        await newDraftThread(page);
        const textbox = page.getByRole("textbox", { name: "Message" });

        await ctx.step(
          "S03-C03-S01",
          "Shift+Enter adds a newline and continues the list marker",
          async ({ check }) => {
            await textbox.click();
            await page.keyboard.type("- first item");
            await page.keyboard.press("Shift+Enter");
            let lines = (await composerText(textbox)).split("\n");
            check(
              lines.length === 2,
              `Shift+Enter must add one newline, saw ${JSON.stringify(lines)}.`,
            );
            check(
              lines[1].trimStart().startsWith("-"),
              `The list marker must continue on the new line: ${JSON.stringify(lines)}.`,
            );
            await page.keyboard.type("second item");
            lines = (await composerText(textbox)).split("\n");
            check(
              lines.length === 2 && lines[1].trim() === "- second item",
              `The continued list line was lost: ${JSON.stringify(lines)}.`,
            );
            check(
              (await page.locator("[data-message-author]").count()) === 0,
              "Shift+Enter must not submit the draft.",
            );
          },
        );

        await ctx.step(
          "S03-C03-S02",
          "An unsent draft comes back after a reload",
          async ({ check }) => {
            const project = await projectByName(page, "skill-project");
            await createThreadViaRpc(
              page,
              project.project_id,
              "S03 draft thread",
            );
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await selectProject(page, "skill-project");
            await cardByTitle(page, "S03 draft thread")
              .locator("xpath=./button")
              .first()
              .click();
            await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await textbox.click();
            await textbox.fill("");
            await page.keyboard.type("draft survives reload");
            await page.waitForTimeout(200);
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await selectProject(page, "skill-project");
            await cardByTitle(page, "S03 draft thread")
              .locator("xpath=./button")
              .first()
              .click();
            const restored = page.getByRole("textbox", { name: "Message" });
            await restored.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await page.waitForFunction(
              () =>
                (
                  document.querySelector(
                    '[role="textbox"][aria-label="Message"]',
                  )?.textContent ?? ""
                ).includes("draft survives reload"),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await composerText(restored)).includes("draft survives reload"),
              "The unsent draft must survive a reload.",
            );
          },
        );

        await ctx.step(
          "S03-C03-S03",
          "A / shortcut becomes one atomic composer pill",
          async ({ check }) => {
            await selectCodexModel(page);
            await page.keyboard.press("Escape");
            await page
              .getByRole("listbox", { name: "Agents" })
              .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
              .catch(() => undefined);
            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("/");
            const menu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const option = menu.getByRole("option", {
              name: /\/e2e-skill · Skill/,
            });
            await option.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await menu
                .getByRole("option", { name: /\/e2e-skill · Command/ })
                .count()) === 0,
              "Legacy Codex prompt commands must not appear in the slash menu.",
            );
            await option.click();
            const pill = page.locator(`[data-token="${SKILL_TOKEN}"]`);
            await pill.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await pill.getAttribute("data-extension-kind")) === "skill",
              "The / pill lost its extension kind.",
            );
            check(
              (await pill.getAttribute("data-token")) === SKILL_TOKEN,
              "The / pill does not serialize the skill token.",
            );
          },
        );

        await ctx.step(
          "S03-C03-S04",
          "PNG and TXT attachments render chips, a lightbox and a named download",
          async ({ check }) => {
            await textbox.fill("");
            const attach = page.getByLabel("Attach file to message");
            await attach.setInputFiles({
              name: "pixel.png",
              mimeType: "image/png",
              buffer: PNG_PIXEL,
            });
            await attach.setInputFiles({
              name: "note.txt",
              mimeType: "text/plain",
              buffer: Buffer.from("plain preview body\n"),
            });
            await page
              .getByRole("button", { name: "Open image pixel.png" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page
              .getByRole("button", { name: "Remove note.txt" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page.getByTitle("note.txt").count()) >= 1,
              "The TXT attachment pill must keep its full name in title.",
            );
            check(
              (await page
                .getByRole("button", { name: "Remove pixel.png" })
                .count()) === 1 &&
                (await page
                  .getByRole("button", { name: "Remove note.txt" })
                  .count()) === 1,
              "Every attachment pill must offer its own removal control.",
            );
            await page
              .getByRole("button", { name: "Open image pixel.png" })
              .click();
            const lightbox = page.getByRole("dialog", {
              name: "Image: pixel.png",
            });
            await lightbox.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await lightbox
              .getByRole("button", { name: "Close", exact: true })
              .click();
            await lightbox.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            const before = await helloCount(page);
            await submitViaForm(page, "attachment preview turn");
            await waitHello(page, before + 1);
            const timelineChip = page.getByRole("button", {
              name: "Open note.txt",
            });
            await timelineChip.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await timelineChip.click();
            const download = page.getByRole("link", {
              name: "Download note.txt",
            });
            await download.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const [file] = await Promise.all([
              page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
              download.click(),
            ]);
            check(
              file.suggestedFilename() === "note.txt",
              `The attachment download was named ${file.suggestedFilename()}.`,
            );
            check(
              (await readDownload(file)).includes("plain preview body"),
              "The downloaded attachment body was empty.",
            );
          },
        );

        await ctx.step(
          "S03-C03-S05",
          "Slash rules separate paths, inline skills, hidden legacy Codex prompts and the @ menu",
          async ({ check }) => {
            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("/Users/me/notes.md");
            await page.waitForFunction(
              () =>
                document.querySelector(
                  '[role="listbox"][aria-label="Skills and commands"]',
                ) === null,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .getByRole("listbox", { name: "Skills and commands" })
                .count()) === 0,
              "A path-like slash token must not open the slash menu.",
            );

            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("please /");
            const inlineMenu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await inlineMenu.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await inlineMenu
                .getByRole("option", { name: /\/e2e-skill · Skill/ })
                .count()) === 1,
              "An inline slash menu must offer the skill.",
            );
            check(
              (await inlineMenu
                .getByRole("option", { name: /\/e2e-skill · Command/ })
                .count()) === 0,
              "Legacy Codex prompt commands must not appear in the slash menu.",
            );
            await page.keyboard.press("Escape");

            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("@");
            const mentionMenu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await mentionMenu.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await mentionMenu
                .getByRole("option")
                .filter({ hasText: SKILL_TOKEN })
                .count()) === 0,
              "The @ menu must not list slash skills or commands.",
            );
            await page.keyboard.press("Escape");
            await textbox.fill("");
          },
        );

        await ctx.step(
          "S03-C03-S06",
          "Slash skill selection and manual default send the provider-native invocation",
          async ({ check }) => {
            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("/");
            const slashMenu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await slashMenu.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await slashMenu
                .getByRole("option", { name: /\/e2e-skill · Skill/ })
                .count()) === 1 &&
                (await slashMenu
                  .getByRole("option", { name: /\/e2e-skill · Command/ })
                  .count()) === 0,
              "A line-start slash menu must list the Codex skill and hide legacy prompt commands.",
            );

            const beforeSkill = await helloCount(page);
            await slashMenu
              .getByRole("option", { name: /\/e2e-skill · Skill/ })
              .click();
            const skillPill = page.locator(
              '[data-token="/e2e-skill"][data-extension-kind="skill"]',
            );
            await skillPill.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await textbox.press("Enter");
            await waitHello(page, beforeSkill + 1);
            await waitForThreadIdle(page);

            await textbox.fill("");
            await textbox.click();
            await page.keyboard.type("/e2e-skill");
            await page
              .getByRole("listbox", { name: "Skills and commands" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.keyboard.press("Escape");
            const manualPill = page.locator(
              '[data-token="/e2e-skill"][data-extension-kind="skill"]',
            );
            await manualPill.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const beforeManual = await helloCount(page);
            await textbox.press("Enter");
            await waitHello(page, beforeManual + 1);
            await waitForThreadIdle(page);
          },
        );
      },
    }),

    defineCase({
      id: "S03-C04",
      title: "Local Permissions survives a reload",
      tags: ["composer", "settings"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);

        await ctx.step(
          "S03-C04-S01",
          "A fresh composer starts Supervised and accepts Full Access",
          async ({ check }) => {
            const initial = await activePermission(page);
            check(
              initial === "Supervised",
              `A fresh composer must start Supervised, saw ${initial}.`,
            );
            await choosePermission(page, "Full Access");
            check(
              (await activePermission(page)) === "Full Access",
              "Choosing Full Access did not stick in the popover.",
            );
            check(
              ((await permissionTrigger(page).textContent()) ?? "").includes(
                "Full Access",
              ),
              "The permission trigger does not show the chosen mode.",
            );
          },
        );

        await ctx.step(
          "S03-C04-S02",
          "Full Access is restored from preferences after a reload",
          async ({ check }) => {
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await activePermission(page)) === "Full Access",
              "Full Access did not survive the reload.",
            );
            check(
              ((await permissionTrigger(page).textContent()) ?? "").includes(
                "Full Access",
              ),
              "The reloaded trigger does not show Full Access.",
            );
          },
        );

        await ctx.step(
          "S03-C04-S03",
          "Returning to Supervised also survives a reload",
          async ({ check }) => {
            await choosePermission(page, "Supervised");
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await activePermission(page)) === "Supervised",
              "Supervised did not survive the reload.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S03-C05",
      title: "ArrowUp recalls prior user prompts from the composer",
      tags: ["composer", "history"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const prompts = [
          "history prompt one",
          "history prompt two",
          "history prompt three",
        ];
        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        const textbox = page.getByRole("textbox", { name: "Message" });
        await selectCodexModel(page);
        const known = new Set(
          (await projectThreads(page, projectId)).map((row) => row.thread_id),
        );
        let created = null;

        await ctx.step(
          "S03-C05-S01",
          "Sent prompts persist and a reloaded empty composer recalls the latest",
          async ({ check }) => {
            let hello = await helloCount(page);
            for (const prompt of prompts) {
              await submitViaForm(page, prompt);
              await waitHello(page, hello + 1);
              await waitForThreadIdle(page);
              hello += 1;
            }
            created = await waitForNewThread(page, projectId, known);
            const listing = await apiJson(
              page,
              `/api/threads/${created.thread_id}/turns`,
            );
            const persisted = (listing.turns ?? []).map(
              (turn) => turn.user_message.text,
            );
            check(
              JSON.stringify(persisted) === JSON.stringify(prompts),
              `Persisted user prompts were ${JSON.stringify(persisted)}.`,
            );

            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await selectProject(page, "e2e-repo");
            await page
              .locator(`[data-thread-id="${created.thread_id}"]`)
              .locator("xpath=./button")
              .first()
              .click();
            await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await textbox.click();
            check(
              (await composerText(textbox)) === "",
              "The reopened composer must be empty before ArrowUp.",
            );
            await textbox.press("ArrowUp");
            const recalled = await composerText(textbox);
            check(
              recalled === "history prompt three",
              `The first ArrowUp filled ${JSON.stringify(recalled)}.`,
            );
          },
        );

        await ctx.step(
          "S03-C05-S02",
          "Unchanged ArrowUp and ArrowDown step through prompts and stop at each boundary",
          async ({ check }) => {
            await textbox.press("ArrowUp");
            const second = await composerText(textbox);
            check(
              second === "history prompt two",
              `The second ArrowUp filled ${JSON.stringify(second)}.`,
            );
            await textbox.press("ArrowUp");
            const first = await composerText(textbox);
            check(
              first === "history prompt one",
              `The third ArrowUp filled ${JSON.stringify(first)}.`,
            );
            await textbox.press("ArrowUp");
            const boundary = await composerText(textbox);
            check(
              boundary === "history prompt one",
              `ArrowUp past the first prompt changed the field to ${JSON.stringify(boundary)}.`,
            );

            await textbox.press("ArrowDown");
            const next = await composerText(textbox);
            check(
              next === "history prompt two",
              `ArrowDown filled ${JSON.stringify(next)}.`,
            );
            await textbox.press("ArrowDown");
            const newest = await composerText(textbox);
            check(
              newest === "history prompt three",
              `The second ArrowDown filled ${JSON.stringify(newest)}.`,
            );
            await textbox.press("ArrowDown");
            const newestBoundary = await composerText(textbox);
            check(
              newestBoundary === "history prompt three",
              `ArrowDown past the newest prompt changed the field to ${JSON.stringify(newestBoundary)}.`,
            );
          },
        );

        await ctx.step(
          "S03-C05-S03",
          "Editing recalled text stops stepping, clearing restarts and drafts stay intact",
          async ({ check }) => {
            await page.keyboard.type(" edited");
            const edited = await composerText(textbox);
            check(
              edited === "history prompt three edited",
              `Typing after recall produced ${JSON.stringify(edited)}.`,
            );
            await textbox.press("ArrowUp");
            const afterEdit = await composerText(textbox);
            check(
              afterEdit === edited,
              `ArrowUp overwrote the edited recalled text with ${JSON.stringify(afterEdit)}.`,
            );
            await textbox.press("ArrowDown");
            const afterEditDown = await composerText(textbox);
            check(
              afterEditDown === edited,
              `ArrowDown overwrote the edited recalled text with ${JSON.stringify(afterEditDown)}.`,
            );

            await textbox.fill("");
            check(
              (await composerText(textbox)) === "",
              "Clearing the composer did not empty the field.",
            );
            await textbox.press("ArrowDown");
            const emptyDown = await composerText(textbox);
            check(
              emptyDown === "",
              `ArrowDown on an empty composer filled ${JSON.stringify(emptyDown)}.`,
            );
            await textbox.press("ArrowUp");
            const restarted = await composerText(textbox);
            check(
              restarted === "history prompt three",
              `ArrowUp after clearing filled ${JSON.stringify(restarted)}.`,
            );

            await textbox.fill("unsent draft text");
            await textbox.press("ArrowUp");
            const draft = await composerText(textbox);
            check(
              draft === "unsent draft text",
              `ArrowUp overwrote a non-empty draft with ${JSON.stringify(draft)}.`,
            );
          },
        );
      },
    }),
  ],
});
