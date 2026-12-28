// S16 — Agent Team Protocol v5 browser acceptance.
//
// Real embedded `./target/debug/braid`, real managed Chromium, real SQLite and
// the real `braid.agent-team` sidecar process. Every case drives the UI first
// and only uses authenticated HTTP/RPC reads (or a filesystem write into a real
// worker worktree while the fake provider runs) where a deterministic provider
// cannot emit the corresponding evidence itself.

import { existsSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  apiJson,
  closeReview,
  createThreadThroughUi,
  ensureBaseline,
  openSettingsCategory,
  projectIdByName,
  projectThreads,
  rawRpc,
  selectCodexModel,
  selectProject,
  submitViaForm,
  waitForNewThread,
  waitForThreadIdle,
} from "../helpers.js";
import {
  DEFAULT_TIMEOUT,
  defineCase,
  defineSuite,
  LONG_TIMEOUT,
} from "../suite-context.js";

const REPO = "e2e-repo";

/** Sends one same-origin authenticated request through the workbench page. */
async function apiRequest(page, method, urlPath, body) {
  return page.evaluate(
    async ({ method: verb, urlPath: target, body: payload }) => {
      const response = await fetch(target, {
        method: verb,
        credentials: "same-origin",
        headers:
          payload === undefined
            ? undefined
            : { "content-type": "application/json" },
        body: payload === undefined ? undefined : JSON.stringify(payload),
      });
      const text = await response.text();
      let data = null;
      if (text) {
        try {
          data = JSON.parse(text);
        } catch {
          data = null;
        }
      }
      return { status: response.status, ok: response.ok, data, text };
    },
    { method, urlPath, body },
  );
}

/** Creates one Main Session thread with the deterministic Codex provider. */
async function createMainThread(
  ctx,
  page,
  projectId,
  prompt = "hello main session",
) {
  await selectProject(page, REPO);
  const known = new Set(
    (await projectThreads(page, projectId)).map((row) => row.thread_id),
  );
  await createThreadThroughUi(page);
  await selectCodexModel(page);
  ctx.sandbox.providers.setCodexMode("fast");
  ctx.sandbox.providers.setClaudeMode("fast");
  await submitViaForm(page, prompt);
  const thread = await waitForNewThread(page, projectId, known);
  await waitForThreadIdle(page);
  await page
    .locator(`[data-thread-card][data-thread-id="${thread.thread_id}"]`)
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return thread;
}

/** Waits for a helper-created thread to be selected and idle. */
async function waitTimelineSettled(page) {
  await page
    .locator('[data-testid="virtual-timeline-scroll"]')
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await waitForThreadIdle(page);
}

/** Opens the Agent Team plugin settings section in the Settings dialog. */
async function openAgentTeamSettings(page) {
  const dialog = await openSettingsCategory(page, "Agent Team");
  const tabs = dialog.getByRole("tablist", { name: "Agent Team" });
  await tabs.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return { dialog, tabs };
}

/** Completes the Settings dialog and closes it. */
async function closeSettings(page) {
  const dialog = page.getByRole("dialog", { name: "Settings" });
  if (await dialog.isVisible().catch(() => false)) {
    await dialog
      .getByRole("button", { name: "Close settings", exact: true })
      .click();
    await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  }
}

/** Types into the composer and waits for the Task Packet capsule. */
async function typeComposerText(page, text) {
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await textbox.click();
  await page.keyboard.type(text);
}

/** Clears the composer textbox. */
async function clearComposer(page) {
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.fill("");
  await page.keyboard.press("Escape").catch(() => undefined);
}

/**
 * Expands the collapsed Task Packet capsule, applies optional drawer fields,
 * and dismisses the drawer through Escape.
 */
async function fillTaskPacketAndClose(
  page,
  { provider, verifyCommands, writeScope },
) {
  const capsule = page.getByTestId("task-packet-capsule");
  await capsule.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await capsule.click();
  const drawer = page.getByRole("dialog", { name: "Task Packet" });
  await drawer.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  if (provider) {
    await drawer.getByLabel("Provider", { exact: true }).selectOption(provider);
  }
  if (writeScope !== undefined) {
    await drawer.getByLabel("Write scope", { exact: true }).fill(writeScope);
  }
  if (verifyCommands !== undefined) {
    await drawer
      .getByLabel("Verify commands", { exact: true })
      .fill(verifyCommands);
  }
  await page.keyboard.press("Escape");
  await drawer.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/** Submits the composer form with its send control. */
async function submitComposer(page) {
  await page
    .locator(
      "form:has([role='textbox'][aria-label='Message']) button[type='submit']",
    )
    .click();
}

/** Waits for a new Agent Team worker card and returns its worker id. */
async function waitForNewWorkerCard(page, knownIds, predicate = "any") {
  const deadline = Date.now() + LONG_TIMEOUT;
  while (Date.now() < deadline) {
    const rows = page.locator("[data-agent-team-worker]");
    const count = await rows.count();
    for (let index = 0; index < count; index += 1) {
      const row = rows.nth(index);
      const id = await row.getAttribute("data-agent-team-worker");
      if (!id || knownIds.has(id)) continue;
      if (predicate === "any") return id;
      const status = await row.getAttribute("data-agent-team-worker-status");
      if (status === predicate) return id;
    }
    await delay(100);
  }
  throw new Error(`No new Agent Team worker card matched ${predicate}`);
}

/** Current worker ids rendered on the main timeline. */
async function workerIdsOnTimeline(page) {
  const ids = await page
    .locator("[data-agent-team-worker]")
    .evaluateAll((nodes) =>
      nodes.map((node) => node.getAttribute("data-agent-team-worker") ?? ""),
    );
  return new Set(ids.filter(Boolean));
}

/** Waits until one timeline worker card reaches its requested status. */
async function waitForWorkerStatus(
  page,
  workerId,
  status,
  timeout = LONG_TIMEOUT,
) {
  await page.waitForFunction(
    ({ id, wanted }) =>
      document
        .querySelector(`[data-agent-team-worker="${id}"]`)
        ?.getAttribute("data-agent-team-worker-status") === wanted,
    { id: workerId, wanted: status },
    { timeout },
  );
}

/**
 * Watches the sandbox worktree root for a newly created Agent Worker checkout
 * and writes a deterministic new document into it so the real host backfills
 * `changed_files` and persists a thread artifact at completion.
 */
function watchForWorkerWorktreeAndWriteDoc(ctx, relativePath, content) {
  const repoWorktrees = path.join(
    ctx.sandbox.home,
    ".braid",
    "worktrees",
    REPO,
  );
  const existing = new Set();
  const seed = (dir) => {
    try {
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        if (entry.isDirectory()) existing.add(entry.name);
      }
    } catch {
      // The directory is created when the first worktree is created.
    }
  };
  seed(repoWorktrees);
  return (async () => {
    const deadline = Date.now() + LONG_TIMEOUT;
    while (Date.now() < deadline) {
      let entries = [];
      try {
        entries = readdirSync(repoWorktrees, { withFileTypes: true });
      } catch {
        entries = [];
      }
      for (const entry of entries) {
        if (!entry.isDirectory() || existing.has(entry.name)) continue;
        const root = path.join(repoWorktrees, entry.name);
        if (!existsSync(path.join(root, ".git"))) continue;
        const target = path.join(root, relativePath);
        mkdirSync(path.dirname(target), { recursive: true });
        writeFileSync(target, content);
        return root;
      }
      await delay(10);
    }
    throw new Error(
      `No new Agent Worker worktree appeared under ${repoWorktrees}`,
    );
  })();
}

/** Dispatches one line-start Agent Team mention through the real Composer. */
async function dispatchAgent(
  page,
  { agent, goal, provider, verifyCommands, writeScope },
) {
  await typeComposerText(page, `@${agent} ${goal}`);
  await fillTaskPacketAndClose(page, { provider, verifyCommands, writeScope });
  await submitComposer(page);
}

/** Opens the workbench Plugins page on its Installed view. */
async function openInstalledPlugins(page) {
  await page
    .getByRole("button", { name: "Plugins", exact: true })
    .first()
    .click();
  const pageRoot = page.getByRole("region", {
    name: "Plugin marketplace",
    exact: true,
  });
  await pageRoot.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await pageRoot.getByRole("tab", { name: "Installed", exact: true }).click();
  const article = pageRoot.locator('article[aria-label="Agent Team"]');
  await article.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return { pageRoot, article };
}

/** Toggles the Agent Team plugin through the real Plugins UI and returns to workspace. */
async function toggleAgentTeamPlugin(page, enabled) {
  const { pageRoot, article } = await openInstalledPlugins(page);
  const toggle = article.getByRole("switch", { name: "Toggle Agent Team" });
  const checked = (await toggle.getAttribute("aria-checked")) === "true";
  if (checked !== enabled) {
    await toggle.click();
  }
  await page.waitForFunction(
    (wanted) =>
      document
        .querySelector('article[aria-label="Agent Team"] button[role="switch"]')
        ?.getAttribute("aria-checked") === (wanted ? "true" : "false"),
    enabled,
    { timeout: LONG_TIMEOUT },
  );
  await pageRoot
    .getByRole("button", { name: "Back to workspace", exact: true })
    .click();
  await pageRoot.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  await page
    .getByRole("button", { name: "Search threads", exact: true })
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
}

/** Opens one worker detail tab by clicking its row in SessionContextPanel. */
async function openWorkerFromContextPanel(page, workerId) {
  const row = page.locator(`[data-session-context-agent-worker="${workerId}"]`);
  await row.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await row.click();
  const panel = page.getByTestId("agent-team-worker-panel");
  await panel.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return panel;
}

/** Parses the compact token total out of the worker panel header badge. */
function parsePanelTokens(text) {
  const match = /([\d.]+)(k|M)? tok/.exec(text ?? "");
  if (!match) return null;
  const value = Number(match[1]);
  const unit = match[2] === "k" ? 1_000 : match[2] === "M" ? 1_000_000 : 1;
  return Number.isFinite(value) ? Math.round(value * unit) : null;
}

/** Opens Usage from the sidebar footer and waits for the report to settle. */
async function openUsagePage(page) {
  await page
    .locator('fieldset[aria-label="Sidebar actions"]')
    .getByRole("button", { name: "Usage", exact: true })
    .click();
  const usage = page.getByRole("region", { name: "Usage", exact: true });
  await usage.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await page.waitForFunction(
    () => {
      const region = document.querySelector('section[aria-label="Usage"]');
      const text = region?.textContent ?? "";
      return text.length > 0 && !/Loading usage/i.test(text);
    },
    undefined,
    { timeout: LONG_TIMEOUT },
  );
  return usage;
}

/** Closes the Usage page through Back. */
async function leaveUsagePage(usage) {
  await usage.getByRole("button", { name: "Back", exact: true }).click();
  await usage.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

export default defineSuite({
  id: "S16",
  title: "Agent Team v5 browser acceptance",
  description:
    "Real embedded-host acceptance of the Agent Team Protocol v5 surfaces: three-tab sidecar settings with unified zh/en copy, Composer mentions and Task Packet drawer, real worker collaboration with Artifacts pinning and the route-B worker detail panel, usage source and BY AGENT distribution, and real plugin hot-disable/re-enable graceful degradation.",
  feature: "src/features/plugins",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S16-C01",
      title:
        "Settings → Plugins → Agent Team shows unified zh/en copy and the three sidecar tabs",
      tags: ["agent-team", "plugins", "settings"],
      timeout: 180_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);

        await ctx.step(
          "S16-C01-S01",
          "English Agent Team settings renders three tabs, four built-ins, policy notes and no legacy role copy",
          async ({ check }) => {
            const { dialog, tabs } = await openAgentTeamSettings(page);
            const tabNames = await tabs
              .getByRole("tab")
              .evaluateAll((nodes) =>
                nodes.map((node) => (node.textContent ?? "").trim()),
              );
            check(
              tabNames.length === 3,
              `Agent Team settings must render 3 tabs, saw ${JSON.stringify(tabNames)}.`,
            );
            check(
              tabNames[0] === "Team Agents (4)",
              `The first tab must count all 4 built-in Team Agents, saw ${tabNames[0]}.`,
            );
            check(
              tabNames[1] === "Collaboration Policy",
              `The second tab must be Collaboration Policy, saw ${tabNames[1]}.`,
            );
            check(
              tabNames[2] === "Playbooks (3)",
              `The third tab must count 3 built-in Playbooks, saw ${tabNames[2]}.`,
            );
            const text = (await dialog.textContent()) ?? "";
            for (const agentId of [
              "scout",
              "implementer",
              "reviewer",
              "orchestrator",
            ]) {
              check(
                text.includes(`@${agentId}`),
                `The Team Agents tab must list built-in @${agentId}.`,
              );
            }
            for (const display of [
              "Scout",
              "Implementer",
              "Reviewer",
              "Orchestrator",
            ]) {
              check(
                text.includes(display),
                `The Team Agents tab must name ${display}.`,
              );
            }
            check(
              text.includes("Heterogeneous avoidance (Upstream + Main)"),
              "The Team Agents tab must expose the heterogeneous avoidance switch.",
            );
            check(
              text.includes("Supervised → isolated_worktree"),
              "The Team Agents tab must explain Supervised → isolated_worktree.",
            );
            const switches = await dialog
              .getByRole("switch", {
                name: "Heterogeneous avoidance (Upstream + Main)",
              })
              .count();
            check(
              switches === 4,
              `Every built-in Team Agent card must carry its heterogeneous switch, saw ${switches}.`,
            );
            check(
              !text.includes("@role:") && !/\bOld Roles\b|\bRoles\b/.test(text),
              "The Agent Team settings DOM must not render @role: or the legacy Roles label.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C01-S02",
          "Collaboration Policy and Playbooks tabs show their sidecar content",
          async ({ check }) => {
            const { dialog, tabs } = await openAgentTeamSettings(page);
            await tabs
              .getByRole("tab", { name: "Collaboration Policy" })
              .click();
            await dialog
              .getByText("Save policy", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const policyText = (await dialog.textContent()) ?? "";
            check(
              policyText.includes("Max concurrency 4"),
              "The Collaboration Policy tab must show the default concurrency.",
            );
            check(
              policyText.includes("Review rounds limit 2"),
              "The Collaboration Policy tab must show the default review-round limit.",
            );
            await tabs.getByRole("tab", { name: /^Playbooks \(3\)$/ }).click();
            await dialog
              .getByText("@feature-flow", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const playbooksText = (await dialog.textContent()) ?? "";
            for (const token of [
              "@feature-flow",
              "@review-gate",
              "@parallel-implement",
            ]) {
              check(
                playbooksText.includes(token),
                `The Playbooks tab must list ${token}.`,
              );
            }
            check(
              !playbooksText.includes("@role:") &&
                !/\bRoles\b/.test(playbooksText),
              "The Playbooks tab must not leak legacy role vocabulary.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C01-S03",
          "Switching the interface to Chinese localizes the sidecar settings tabs and copy",
          async ({ check }) => {
            const { dialog } = await openAgentTeamSettings(page);
            const nav = dialog.getByRole("navigation", {
              name: "Settings categories",
            });
            await nav
              .getByRole("button", { name: "Appearance", exact: true })
              .click();
            await dialog.getByRole("button", { name: /简体中文/ }).click();
            await page.waitForFunction(
              () =>
                document.querySelector("nav")?.textContent?.includes("外观") ===
                true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const chineseDialog = page.getByRole("dialog", { name: "设置" });
            await chineseDialog
              .getByRole("navigation", { name: "设置分类" })
              .getByRole("button", { name: "Agent Team", exact: true })
              .click();
            const tabs = chineseDialog.getByRole("tablist", {
              name: "Agent Team",
            });
            await tabs.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const tabNames = await tabs
              .getByRole("tab")
              .evaluateAll((nodes) =>
                nodes.map((node) => (node.textContent ?? "").trim()),
              );
            check(
              tabNames[0] === "团队 Agent (4)",
              `Chinese first tab must read 团队 Agent (4), saw ${tabNames[0]}.`,
            );
            check(
              tabNames[1] === "协作策略",
              `Chinese second tab must read 协作策略, saw ${tabNames[1]}.`,
            );
            check(
              tabNames[2] === "Playbooks (3)",
              `Chinese third tab must keep Playbooks (3), saw ${tabNames[2]}.`,
            );
            const zhText = (await chineseDialog.textContent()) ?? "";
            check(
              zhText.includes("异构路由避让（Upstream + Main）"),
              "Chinese settings must localize the heterogeneous avoidance switch.",
            );
            check(
              zhText.includes("Supervised") &&
                zhText.includes("isolated_worktree") &&
                zhText.includes("隔离工作树"),
              "Chinese settings must retain the Supervised → isolated_worktree policy explanation.",
            );
            for (const agentId of [
              "scout",
              "implementer",
              "reviewer",
              "orchestrator",
            ]) {
              check(
                zhText.includes(`@${agentId}`),
                `Chinese settings must still list @${agentId}.`,
              );
            }
            await tabs.getByRole("tab", { name: /^Playbooks \(3\)$/ }).click();
            const zhPlaybooks = (await chineseDialog.textContent()) ?? "";
            for (const token of [
              "@feature-flow",
              "@review-gate",
              "@parallel-implement",
            ]) {
              check(
                zhPlaybooks.includes(token),
                `Chinese Playbooks must list ${token}.`,
              );
            }
            check(
              !zhText.includes("@role:") &&
                !zhPlaybooks.includes("@role:") &&
                !/\bOld Roles\b/.test(zhText + zhPlaybooks),
              "Chinese settings must never render @role: or legacy Roles copy.",
            );
            await closeSettings(page);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S16-C02",
      title:
        "Composer @ mention menu, collapsed Task Packet drawer and Escape contract",
      tags: ["agent-team", "composer"],
      timeout: 180_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);
        let threadId = "";

        await ctx.step(
          "S16-C02-S01",
          "Create a Main Session thread with a pinned Plan artifact",
          async ({ check }) => {
            const thread = await createMainThread(ctx, page, projectId);
            threadId = thread.thread_id;
            check(
              Boolean(threadId),
              "The Main Session thread must be created.",
            );
            const upserted = await apiRequest(
              page,
              "POST",
              `/api/threads/${threadId}/artifacts`,
              {
                path: "docs/acceptance-plan.md",
                title: "Acceptance Plan",
                kind: "plan",
                source: "main_session",
                source_worker_id: null,
                pinned: true,
              },
            );
            check(
              upserted.ok && upserted.data?.pinned === true,
              `The real Thread Artifact API must persist a pinned Plan: HTTP ${upserted.status} ${upserted.text}`,
            );
            await waitTimelineSettled(page);
            check(
              (await page
                .locator('[data-testid="session-context-panel"]')
                .count()) === 1,
              "The created Main Session must render SessionContextPanel.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C02-S02",
          "Typing @ groups Team Agents and Playbooks without @role:",
          async ({ check }) => {
            await typeComposerText(page, "@");
            const menu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const teamGroup = menu.locator(
              'fieldset[data-mention-group="team-agents"]',
            );
            await teamGroup.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await teamGroup.locator('[role="option"]').count()) === 4,
              "The Team Agents group must list four agents.",
            );
            for (const token of [
              "@scout",
              "@implementer",
              "@reviewer",
              "@orchestrator",
            ]) {
              check(
                (await menu
                  .locator('[role="option"]')
                  .filter({ hasText: token })
                  .count()) >= 1,
                `The @ menu must offer ${token}.`,
              );
            }
            const playbooksGroup = menu.locator(
              'fieldset[data-mention-group="playbooks"]',
            );
            await playbooksGroup.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            for (const token of [
              "@feature-flow",
              "@review-gate",
              "@parallel-implement",
            ]) {
              check(
                (await menu
                  .locator('[role="option"]')
                  .filter({ hasText: token })
                  .count()) >= 1,
                `The @ menu must offer ${token}.`,
              );
            }
            const menuText = (await menu.textContent()) ?? "";
            check(
              !menuText.includes("@role:"),
              "The Composer @ mention menu must never render @role:.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C02-S03",
          "Selecting @implementer shows the collapsed Task Packet capsule",
          async ({ check }) => {
            await clearComposer(page);
            await typeComposerText(page, "@");
            const menu = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await menu.getByRole("option", { name: /^@implementer —/ }).click();
            const capsule = page.getByTestId("task-packet-capsule");
            await capsule.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const capsuleText = (await capsule.textContent()) ?? "";
            check(
              capsuleText.includes("Dispatch to @implementer"),
              `The Task Packet capsule must name the target, saw ${capsuleText}.`,
            );
            check(
              (await capsule.getAttribute("aria-expanded")) === "false",
              "The Task Packet capsule must start collapsed.",
            );
            check(
              (await page.getByTestId("task-packet-drawer").count()) === 0,
              "The Task Packet drawer must stay closed until expanded.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C02-S04",
          "Expanding the drawer exposes handoff context, engine, worktree isolation, scope and verify fields, then Escape collapses it",
          async ({ check }) => {
            const capsule = page.getByTestId("task-packet-capsule");
            await capsule.click();
            const drawer = page.getByRole("dialog", { name: "Task Packet" });
            await drawer.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await capsule.getAttribute("aria-expanded")) === "true",
              "Clicking the capsule must expand the drawer.",
            );
            const summary = drawer.getByRole("checkbox", {
              name: "Main Session recent summary",
            });
            const artifact = drawer.getByRole("checkbox", {
              name: "Artifact: Acceptance Plan",
            });
            check(
              await summary.isChecked(),
              "The Main Session recent summary must default to checked.",
            );
            check(
              await artifact.isChecked(),
              "Pinned artifacts must default to checked in the Task Packet drawer.",
            );
            await summary.click();
            check(
              !(await summary.isChecked()),
              "The Main Session summary checkbox must be editable.",
            );
            await summary.click();
            check(
              await summary.isChecked(),
              "Re-checking the Main Session summary must stick.",
            );
            const isolation = drawer.getByLabel("Isolation mode", {
              exact: true,
            });
            check(
              (await isolation.inputValue()) === "isolated_worktree",
              `Supervised @implementer must default to isolated_worktree, saw ${await isolation.inputValue()}.`,
            );
            const provider = drawer.getByLabel("Provider", { exact: true });
            const providerOptions = await provider
              .locator("option")
              .evaluateAll((nodes) => nodes.map((node) => node.value));
            check(
              providerOptions.includes("codex") &&
                providerOptions.includes("claude"),
              `The drawer must offer engine override options, saw ${JSON.stringify(providerOptions)}.`,
            );
            await drawer
              .getByLabel("Write scope", { exact: true })
              .fill("src/**");
            await drawer
              .getByLabel("Read scope", { exact: true })
              .fill("docs, src");
            const verify = drawer.getByLabel("Verify commands", {
              exact: true,
            });
            await verify.fill("echo verification-ok");
            check(
              (await drawer
                .getByLabel("Write scope", { exact: true })
                .inputValue()) === "src/**" &&
                (await verify.inputValue()) === "echo verification-ok",
              "Scope and verify fields must accept editable values.",
            );
            const drawerText = (await drawer.textContent()) ?? "";
            check(
              !drawerText.includes("@role:"),
              "The Task Packet drawer must never render @role:.",
            );
            await page.keyboard.press("Escape");
            await drawer.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            check(
              (await page.getByTestId("task-packet-drawer").count()) === 0 &&
                (await capsule.getAttribute("aria-expanded")) === "false",
              "Escape must collapse the Task Packet drawer.",
            );
            check(
              (await page.getByTestId("task-packet-capsule").count()) === 1,
              "The collapsed capsule must remain after Escape.",
            );
            await clearComposer(page);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S16-C03",
      title:
        "Real worker collaboration closed loop: cards, feedback banner, Artifacts pin and route-B worker panel",
      tags: ["agent-team", "workers", "artifacts"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);
        let threadId = "";
        let workerId = "";
        let writer = null;

        await ctx.step(
          "S16-C03-S01",
          "Run a real @implementer Worker with fake Codex, verification gate, changed files and auto feedback",
          async ({ check }) => {
            const thread = await createMainThread(ctx, page, projectId);
            threadId = thread.thread_id;
            await waitTimelineSettled(page);
            const known = await workerIdsOnTimeline(page);
            writer = watchForWorkerWorktreeAndWriteDoc(
              ctx,
              "docs/agent-team-report.md",
              "# Agent Team Report\n\nCreated inside the real isolated worker worktree.\n",
            );
            ctx.sandbox.providers.setCodexMode("slow");
            await dispatchAgent(page, {
              agent: "implementer",
              goal: "build the agent team report",
              provider: "codex",
              verifyCommands: "echo verification-gate-ok",
              writeScope: "docs",
            });
            const worktreeRoot = await writer;
            check(
              existsSync(
                path.join(worktreeRoot, "docs", "agent-team-report.md"),
              ),
              "The watcher must write the report into the real worker worktree.",
            );
            ctx.sandbox.providers.setCodexMode("fast");
            workerId = await waitForNewWorkerCard(page, known, "any");
            await waitForWorkerStatus(page, workerId, "completed");
            await waitForThreadIdle(page);
            const card = page.locator(`[data-agent-team-worker="${workerId}"]`);
            const cardText = (await card.textContent()) ?? "";
            check(
              cardText.includes("@implementer"),
              `The Main Session worker card must belong to @implementer, saw ${cardText.slice(0, 200)}.`,
            );
            check(
              cardText.includes("Completed"),
              "The worker card must report completion.",
            );
            const verification = card.getByTestId("agent-worker-verification");
            await verification.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await verification.textContent())?.includes(
                "Verification Gate passed",
              ) === true,
              "The worker card must report a passed Verification Gate.",
            );
            check(
              (await card
                .locator(
                  '[data-agent-worker-verification-command="echo verification-gate-ok"]',
                )
                .count()) === 1,
              "The Verification Gate must show the real executed command.",
            );
            const changed = card.getByTestId("agent-worker-changed-files");
            await changed.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              ((await changed.textContent()) ?? "").includes(
                "docs/agent-team-report.md",
              ),
              `The worker card must report real changed_files, saw ${(await changed.textContent()) ?? ""}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C03-S02",
          "The Main Session shows the dedicated Agent Team feedback banner, not a background-task notice",
          async ({ check }) => {
            const banner = page.locator(
              '[data-directed-wake="agent_team_feedback"]',
            );
            await banner.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const bannerText = (await banner.textContent()) ?? "";
            check(
              bannerText.includes(
                "Agent Worker finished · results were returned to the main session automatically",
              ),
              `The feedback banner must carry the Agent Team source copy, saw ${bannerText}.`,
            );
            check(
              !bannerText.includes("Background task finished") &&
                (await page.locator('[data-directed-wake="true"]').count()) ===
                  0,
              "Agent Team feedback must not be labelled as a background task.",
            );
            check(
              (await page
                .locator('[data-testid^="agent-team-worker-"]')
                .count()) >= 1,
              "The main timeline must keep the Agent Worker card.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C03-S03",
          "Pin a real Spec/Plan artifact through the API and UI and verify the single Artifacts section",
          async ({ check }) => {
            const upserted = await apiRequest(
              page,
              "POST",
              `/api/threads/${threadId}/artifacts`,
              {
                path: "docs/acceptance-spec.md",
                title: "Acceptance Spec",
                kind: "spec",
                source: "main_session",
                source_worker_id: null,
                pinned: false,
              },
            );
            check(
              upserted.ok && upserted.data?.artifact_id,
              `Thread Artifact API must upsert the Spec: HTTP ${upserted.status} ${upserted.text}`,
            );
            const artifactsSection = page.getByTestId(
              "session-context-artifacts",
            );
            await artifactsSection.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            check(
              (await page.getByTestId("session-context-artifacts").count()) ===
                1,
              "SessionContextPanel must render exactly one Artifacts section.",
            );
            const toggle = page.getByTestId("session-context-artifacts-toggle");
            if ((await toggle.getAttribute("aria-expanded")) !== "true") {
              await toggle.click();
            }
            const list = page.getByTestId("session-context-artifacts-list");
            await list.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const listText = (await list.textContent()) ?? "";
            check(
              listText.includes("acceptance-spec.md") &&
                listText.includes("Spec"),
              "The Artifacts section must list the persisted Spec with its kind badge.",
            );
            check(
              listText.includes("agent-team-report.md"),
              "The Artifacts section must also merge the worker report artifact.",
            );
            const pin = page.locator(
              '[data-session-context-artifact-pin="docs/acceptance-spec.md"]',
            );
            await pin.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await pin.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    '[data-session-context-artifact-pin="docs/acceptance-spec.md"]',
                  )
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await pin.textContent())?.trim() === "Pinned",
              "Pin must flip the artifact to Pinned.",
            );
            const listed = await apiJson(
              page,
              `/api/threads/${threadId}/artifacts`,
            );
            const artifacts = Array.isArray(listed)
              ? listed
              : (listed.artifacts ?? []);
            const spec = artifacts.find(
              (artifact) => artifact.path === "docs/acceptance-spec.md",
            );
            check(
              spec?.pinned === true,
              "The host must persist the UI pin through thread_artifact_set_pinned.",
            );
            check(
              artifacts.some(
                (artifact) =>
                  artifact.path === "docs/agent-team-report.md" &&
                  artifact.source === "agent_worker",
              ),
              "The worker's changed document must be auto-persisted as an agent_worker artifact.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C03-S04",
          "Composer Task Packet links to the pinned artifact",
          async ({ check }) => {
            await typeComposerText(
              page,
              "@implementer continue from pinned spec",
            );
            const capsule = page.getByTestId("task-packet-capsule");
            await capsule.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await capsule.click();
            const drawer = page.getByRole("dialog", { name: "Task Packet" });
            await drawer.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const artifact = drawer.getByRole("checkbox", {
              name: "Artifact: Acceptance Spec",
            });
            await artifact.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              await artifact.isChecked(),
              "The Composer Task Packet must pre-check the pinned Acceptance Spec artifact.",
            );
            await page.keyboard.press("Escape");
            await drawer.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            await clearComposer(page);
          },
          { page },
        );

        await ctx.step(
          "S16-C03-S05",
          "SessionContextPanel separates Agent Workers from Native Subagents and shows session-wide cost",
          async ({ check }) => {
            const workersSection = page.getByTestId(
              "session-context-agent-workers",
            );
            await workersSection.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const workersText = (await workersSection.textContent()) ?? "";
            check(
              workersText.includes("Agent Workers"),
              "The split section must title itself Agent Workers.",
            );
            check(
              !workersText.includes("Native Subagents"),
              "Agent Workers must not contain the Native Subagents heading.",
            );
            const subagents = page.getByTestId("session-context-subagents");
            check(
              (await subagents.count()) === 0 ||
                !(await workersSection
                  .locator('[data-testid="session-context-subagents"]')
                  .count()),
              "Native Subagents must render as an independent sibling section.",
            );
            const rollup = page.getByTestId("session-context-cost-rollup");
            await rollup.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const total = page.getByTestId("session-context-cost-total");
            const totalText = (await total.textContent()) ?? "";
            check(
              /tok/.test(totalText),
              `The session-wide cost rollup must show token totals, saw ${totalText}.`,
            );
            await rollup.click();
            const breakdown = page.getByTestId(
              "session-context-cost-breakdown",
            );
            await breakdown.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await breakdown
                .locator('[data-cost-item="main_session"]')
                .count()) === 1 &&
                (await breakdown
                  .locator(`[data-cost-item="${workerId}"]`)
                  .count()) === 1,
              "The cost breakdown must include both Main Session and the implementer worker.",
            );
            const row = page.locator(
              `[data-session-context-agent-worker="${workerId}"]`,
            );
            check(
              ((await row.textContent()) ?? "").includes("@implementer") &&
                ((await row.textContent()) ?? "").includes("Completed"),
              "The Agent Workers list must show the completed implementer slot.",
            );
            check(
              (await page
                .getByTestId("session-context-agent-team-slots")
                .textContent()) === "0/4",
              "No active worker may be counted after completion.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C03-S06",
          "Opening the Agent Worker row renders the route-B panel and a follow-up appends a turn without overwriting cumulative usage",
          async ({ check }) => {
            const panel = await openWorkerFromContextPanel(page, workerId);
            check(
              (await page
                .locator('[data-workbench-tab-kind="agent_team_worker"]')
                .count()) === 1,
              "Clicking the context worker row must open the dedicated workbench tab.",
            );
            const firstTurn = panel.locator(
              '[data-agent-worker-turn-ordinal="1"]',
            );
            await firstTurn.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            check(
              ((await firstTurn.textContent()) ?? "").includes(
                "build the agent team report",
              ),
              "Turn #1 must render the Main-Session-format user bubble with the Task Packet goal.",
            );
            check(
              ((await firstTurn.textContent()) ?? "").includes(
                "hello from fake",
              ),
              "Turn #1 must render the assistant reply.",
            );
            const usageBadge = panel.getByTestId("agent-worker-panel-usage");
            const beforeTokens = parsePanelTokens(
              (await usageBadge.textContent()) ?? "",
            );
            check(
              beforeTokens !== null && beforeTokens > 0,
              `The panel header must show cumulative tokens, saw ${await usageBadge.textContent()}.`,
            );
            const followup = panel.getByLabel("Follow up with Agent Worker");
            await followup.fill("markdown showcase follow-up");
            await panel.getByRole("button", { name: "Send follow-up" }).click();
            await panel.waitForFunction(
              () =>
                document.querySelectorAll("[data-agent-worker-turn]").length >=
                  2 &&
                Array.from(
                  document.querySelectorAll("[data-agent-worker-turn]"),
                ).every(
                  (node) =>
                    node.getAttribute("data-agent-worker-turn-status") ===
                    "completed",
                ),
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            const secondTurn = panel.locator(
              '[data-agent-worker-turn-ordinal="2"]',
            );
            await secondTurn.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const secondText = (await secondTurn.textContent()) ?? "";
            check(
              secondText.includes("Turn #2 · Follow-up") &&
                secondText.includes("markdown showcase follow-up"),
              "Turn #2 must render an independent Follow-up turn bubble.",
            );
            check(
              secondText.includes("Release notes") &&
                secondText.includes("Faster startup") &&
                secondText.includes("const answer = 42"),
              "The follow-up reply must render Markdown heading, list and code block.",
            );
            check(
              (await panel
                .locator('[data-agent-worker-turn-ordinal="1"]')
                .count()) === 1 &&
                (
                  (await panel
                    .locator('[data-agent-worker-turn-ordinal="1"]')
                    .textContent()) ?? ""
                ).includes("hello from fake"),
              "The follow-up must not overwrite Turn #1.",
            );
            const afterText = (await usageBadge.textContent()) ?? "";
            const afterTokens = parsePanelTokens(afterText);
            check(
              afterTokens !== null && afterTokens > beforeTokens,
              `Cumulative usage must add the follow-up turn (${beforeTokens} -> ${afterTokens}).`,
            );
            const turns = await rawRpc(page, "agent_team_worker_turns", {
              thread_id: threadId,
              worker_id: workerId,
            });
            check(
              (turns?.turns?.length ?? 0) === 2,
              `The real host must persist 2 worker turns, saw ${turns?.turns?.length}.`,
            );
            await closeReview(page);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S16-C04",
      title:
        "Worker detail renders shared conversation components, tool inspector and failed-worker retry",
      tags: ["agent-team", "workers", "session-detail"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);

        await ctx.step(
          "S16-C04-S01",
          "A completed Claude worker renders a ThoughtRow and assistant reply in Main Session format",
          async ({ check }) => {
            await createMainThread(ctx, page, projectId);
            await waitTimelineSettled(page);
            const known = await workerIdsOnTimeline(page);
            ctx.sandbox.providers.setClaudeMode("deltas");
            await dispatchAgent(page, {
              agent: "implementer",
              goal: "think through the acceptance flow",
              provider: "claude",
            });
            const workerId = await waitForNewWorkerCard(page, known, "any");
            await waitForWorkerStatus(page, workerId, "completed");
            await waitForThreadIdle(page);
            const panel = await openWorkerFromContextPanel(page, workerId);
            const turn = panel.locator('[data-agent-worker-turn-ordinal="1"]');
            await turn.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              ((await turn.textContent()) ?? "").includes(
                "think through the acceptance flow",
              ),
              "The worker detail must render the user prompt bubble.",
            );
            const thought = turn.locator("[data-work-reasoning]");
            await thought.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await thought.getAttribute("open")) === null,
              "The worker ThoughtRow must start collapsed.",
            );
            await thought.locator("summary").click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    '[data-agent-worker-turn-ordinal="1"] [data-work-reasoning]',
                  )
                  ?.hasAttribute("open") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await thought.textContent()) ?? "").includes("partial thought"),
              "The expanded ThoughtRow must show the streamed reasoning.",
            );
            check(
              ((await turn.textContent()) ?? "").includes("dedup answer"),
              "The worker detail must render the assistant reply.",
            );
            await closeReview(page);
          },
          { page },
        );

        await ctx.step(
          "S16-C04-S02",
          "A live tool call renders WorkLog and opens the ToolCallInspector",
          async ({ check }) => {
            const known = await workerIdsOnTimeline(page);
            ctx.sandbox.providers.setClaudeMode("tool");
            await dispatchAgent(page, {
              agent: "implementer",
              goal: "inspect the workspace with a long command",
              provider: "claude",
            });
            const workerId = await waitForNewWorkerCard(page, known, "any");
            const panel = await openWorkerFromContextPanel(page, workerId);
            const fold = panel.locator("[data-work-fold]").first();
            await fold.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const summary = panel.locator("[data-work-log-summary]").first();
            await summary.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await summary.click();
            const toolRow = panel.locator('[data-tool-call-id="stage-tool"]');
            await toolRow.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const rowText = (await toolRow.textContent()) ?? "";
            check(
              rowText.includes("Bash") || rowText.includes("sleep 30"),
              `The work log must name the live tool, saw ${rowText}.`,
            );
            await toolRow.locator("button").first().click();
            const inspector = toolRow;
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-tool-call-id="stage-tool"]')
                  ?.textContent?.includes("sleep 30") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await inspector.textContent()) ?? "").includes("sleep 30"),
              "The expanded WorkLog row must render ToolCallInspector evidence.",
            );
            check(
              (await panel
                .getByRole("button", { name: /^Open details for / })
                .count()) >= 1,
              "The tool row must expose the dedicated inspector tab action.",
            );
            const cancel = panel.getByRole("button", {
              name: "Cancel Agent Worker",
            });
            await cancel.click();
            await page.waitForFunction(
              (id) =>
                document
                  .querySelector(`[data-agent-team-worker="${id}"]`)
                  ?.getAttribute("data-agent-team-worker-status") ===
                "cancelled",
              workerId,
              { timeout: LONG_TIMEOUT },
            );
            check(
              ((await panel.textContent()) ?? "").includes("Stopped"),
              "The cancelled worker detail must report Stopped.",
            );
            await closeReview(page);
            ctx.sandbox.providers.setClaudeMode("fast");
          },
          { page },
        );

        await ctx.step(
          "S16-C04-S03",
          "A failed worker exposes Retry and retries to completion through the real backend",
          async ({ check }) => {
            const known = await workerIdsOnTimeline(page);
            ctx.sandbox.providers.setClaudeMode("auth_error");
            await dispatchAgent(page, {
              agent: "implementer",
              goal: "fail first then retry",
              provider: "claude",
            });
            const workerId = await waitForNewWorkerCard(page, known, "any");
            await waitForWorkerStatus(page, workerId, "failed");
            await waitForThreadIdle(page).catch(() => undefined);
            const panel = await openWorkerFromContextPanel(page, workerId);
            const retry = panel.getByRole("button", {
              name: "Retry",
              exact: true,
            });
            await retry.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              await retry.isEnabled(),
              "A failed worker must expose an enabled Retry control when the plugin is active.",
            );
            ctx.sandbox.providers.setClaudeMode("fast");
            await retry.click();
            await page.waitForFunction(
              (id) =>
                document
                  .querySelector(`[data-agent-team-worker="${id}"]`)
                  ?.getAttribute("data-agent-team-worker-status") ===
                "completed",
              workerId,
              { timeout: LONG_TIMEOUT },
            );
            await page.waitForFunction(
              () => {
                const turn = document.querySelector(
                  '[data-testid="agent-team-worker-panel"] [data-agent-worker-turn-ordinal="2"]',
                );
                return (
                  turn?.getAttribute("data-agent-worker-turn-status") ===
                    "completed" &&
                  (turn.textContent ?? "").includes("hello from claude fake")
                );
              },
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            const retryTurn = page.locator(
              '[data-testid="agent-team-worker-panel"] [data-agent-worker-turn-ordinal="2"]',
            );
            const retryText = (await retryTurn.textContent()) ?? "";
            check(
              retryText.includes("hello from claude fake") &&
                !retryText.includes("Invalid API key"),
              "The retried turn must complete with the healthy provider response.",
            );
            await closeReview(page);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S16-C05",
      title:
        "Usage source switch and BY AGENT distribution over real host usage",
      tags: ["agent-team", "usage"],
      timeout: 180_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);

        await ctx.step(
          "S16-C05-S01",
          "Create Main Session and worker usage, then open Usage",
          async ({ check }) => {
            await createMainThread(ctx, page, projectId);
            await waitTimelineSettled(page);
            const known = await workerIdsOnTimeline(page);
            ctx.sandbox.providers.setCodexMode("fast");
            await dispatchAgent(page, {
              agent: "scout",
              goal: "scan the repository for usage",
              provider: "codex",
            });
            const workerId = await waitForNewWorkerCard(page, known, "any");
            await waitForWorkerStatus(page, workerId, "completed");
            await waitForThreadIdle(page);
            const usage = await openUsagePage(page);
            const sourceTabs = usage.getByRole("tablist", {
              name: "Usage source",
            });
            await sourceTabs.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const names = await sourceTabs
              .getByRole("tab")
              .evaluateAll((nodes) =>
                nodes.map((node) => (node.textContent ?? "").trim()),
              );
            check(
              names.join("|") ===
                "All chains|Main Session only|Agent Team only",
              `Usage source tabs must be All chains / Main Session only / Agent Team only, saw ${JSON.stringify(names)}.`,
            );
            const byAgent = usage.getByRole("list", { name: "By Agent" });
            await byAgent.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const byAgentText = (await byAgent.textContent()) ?? "";
            check(
              byAgentText.includes("Main Session") &&
                byAgentText.includes("@scout"),
              `BY AGENT must show Main Session and @scout, saw ${byAgentText}.`,
            );
            check(
              await usage
                .getByRole("heading", { name: "By Agent", exact: true })
                .isVisible(),
              "The BY AGENT distribution card heading must be visible.",
            );
          },
          { page },
        );

        await ctx.step(
          "S16-C05-S02",
          "Switching sources re-scopes the BY AGENT distribution",
          async ({ check }) => {
            const usage = page.getByRole("region", {
              name: "Usage",
              exact: true,
            });
            const sourceTabs = usage.getByRole("tablist", {
              name: "Usage source",
            });
            const agentTab = sourceTabs.getByRole("tab", {
              name: "Agent Team only",
            });
            await agentTab.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-usage-source="agent_team"]')
                  ?.getAttribute("aria-selected") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            let byAgentText =
              (await usage
                .getByRole("list", { name: "By Agent" })
                .textContent()) ?? "";
            check(
              byAgentText.includes("@scout") &&
                !byAgentText.includes("Main Session"),
              `Agent Team only must scope BY AGENT to worker agents, saw ${byAgentText}.`,
            );
            const mainTab = sourceTabs.getByRole("tab", {
              name: "Main Session only",
            });
            await mainTab.click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-usage-source="main_session"]')
                  ?.getAttribute("aria-selected") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            byAgentText =
              (await usage
                .getByRole("list", { name: "By Agent" })
                .textContent()) ?? "";
            check(
              byAgentText.includes("Main Session") &&
                !byAgentText.includes("@scout"),
              `Main Session only must scope BY AGENT to the Main Session, saw ${byAgentText}.`,
            );
            await sourceTabs.getByRole("tab", { name: "All chains" }).click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-usage-source="all"]')
                  ?.getAttribute("aria-selected") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await leaveUsagePage(usage);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S16-C06",
      title:
        "Plugin hot-disable degrades Agent Team surfaces gracefully and re-enable restores them",
      tags: ["agent-team", "plugins", "hotplug"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);
        let threadId = "";
        let workerId = "";
        let switchedOff = false;

        try {
          await ctx.step(
            "S16-C06-S01",
            "Create a thread with a historical worker, pinned artifact and open worker detail",
            async ({ check }) => {
              const thread = await createMainThread(ctx, page, projectId);
              threadId = thread.thread_id;
              await waitTimelineSettled(page);
              const known = await workerIdsOnTimeline(page);
              ctx.sandbox.providers.setCodexMode("fast");
              await dispatchAgent(page, {
                agent: "implementer",
                goal: "prepare a historical worker run",
                provider: "codex",
              });
              workerId = await waitForNewWorkerCard(page, known, "any");
              await waitForWorkerStatus(page, workerId, "completed");
              await waitForThreadIdle(page);
              const upserted = await apiRequest(
                page,
                "POST",
                `/api/threads/${threadId}/artifacts`,
                {
                  path: "docs/hotplug-spec.md",
                  title: "Hotplug Spec",
                  kind: "spec",
                  source: "main_session",
                  source_worker_id: null,
                  pinned: true,
                },
              );
              check(
                upserted.ok && upserted.data?.pinned === true,
                `Hotplug fixture artifact must persist: HTTP ${upserted.status} ${upserted.text}`,
              );
              const panel = await openWorkerFromContextPanel(page, workerId);
              check(
                await panel
                  .getByLabel("Follow up with Agent Worker")
                  .isEnabled(),
                "Before disabling, the historical worker detail must accept follow-ups.",
              );
              await closeReview(page);
            },
            { page },
          );

          await ctx.step(
            "S16-C06-S02",
            "Disabling braid.agent-team through Plugins makes worker detail read-only and hides composer Agent Team groups and the drawer",
            async ({ check }) => {
              await toggleAgentTeamPlugin(page, false);
              switchedOff = true;
              const panel = await openWorkerFromContextPanel(page, workerId);
              await panel
                .getByTestId("worker-readonly-notice")
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              check(
                (
                  (await panel
                    .getByTestId("worker-readonly-notice")
                    .textContent()) ?? ""
                ).includes("read-only"),
                "The disabled historical worker must show the read-only notice.",
              );
              check(
                (await panel
                  .getByLabel("Follow up with Agent Worker")
                  .count()) === 0,
                "Follow-up input must be disabled/removed while the plugin is off.",
              );
              check(
                (await panel
                  .getByRole("button", { name: "Send summary to lead" })
                  .count()) === 0,
                "Handoff controls must be removed while the plugin is off.",
              );
              check(
                ((await panel.textContent()) ?? "").includes("hello from fake"),
                "Historical worker turns must stay readable while disabled.",
              );
              await closeReview(page);
              const workers = page.getByTestId("session-context-agent-workers");
              await workers.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await workers
                .getByTestId("session-context-agent-workers-readonly")
                .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              const card = page.locator(
                `[data-agent-team-worker="${workerId}"]`,
              );
              await card.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const relayButton = card.getByRole("button", {
                name: /Dispatch @reviewer/i,
              });
              if ((await relayButton.count()) > 0) {
                check(
                  await relayButton.isDisabled(),
                  "One-click relay controls must be disabled read-only while the plugin is off.",
                );
              }
              const relayBar = card.getByTestId("agent-worker-relay");
              check(
                ((await relayBar.textContent()) ?? "").includes(
                  "Agent Team plugin disabled",
                ),
                "The worker card must label its relay actions read-only.",
              );
            },
            { page },
          );

          await ctx.step(
            "S16-C06-S03",
            "While disabled the generic Artifacts section still renders and Pin stays writable",
            async ({ check }) => {
              const section = page.getByTestId("session-context-artifacts");
              await section.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const toggle = page.getByTestId(
                "session-context-artifacts-toggle",
              );
              if ((await toggle.getAttribute("aria-expanded")) !== "true") {
                await toggle.click();
              }
              const pin = page.locator(
                '[data-session-context-artifact-pin="docs/hotplug-spec.md"]',
              );
              await pin.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
              check(
                (await pin.isEnabled()) &&
                  (await pin.getAttribute("aria-pressed")) === "true",
                "Generic artifact Pin must remain enabled while the plugin is off.",
              );
              await pin.click();
              await page.waitForFunction(
                () =>
                  document
                    .querySelector(
                      '[data-session-context-artifact-pin="docs/hotplug-spec.md"]',
                    )
                    ?.getAttribute("aria-pressed") === "false",
                undefined,
                { timeout: DEFAULT_TIMEOUT },
              );
              const listed = await apiJson(
                page,
                `/api/threads/${threadId}/artifacts`,
              );
              const artifacts = Array.isArray(listed)
                ? listed
                : (listed.artifacts ?? []);
              const spec = artifacts.find(
                (artifact) => artifact.path === "docs/hotplug-spec.md",
              );
              check(
                spec?.pinned === false,
                "Generic artifact unpin must persist through the host while the plugin is disabled.",
              );
              await pin.click();
              await page.waitForFunction(
                () =>
                  document
                    .querySelector(
                      '[data-session-context-artifact-pin="docs/hotplug-spec.md"]',
                    )
                    ?.getAttribute("aria-pressed") === "true",
                undefined,
                { timeout: DEFAULT_TIMEOUT },
              );
            },
            { page },
          );

          await ctx.step(
            "S16-C06-S04",
            "While disabled the Composer @ menu hides Agent Team groups and @implementer opens no Task Packet drawer",
            async ({ check }) => {
              await typeComposerText(page, "@");
              const menu = page.getByRole("listbox", {
                name: "Skills and commands",
              });
              await menu.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              for (const group of [
                "team-agents",
                "playbooks",
                "agent-workers",
              ]) {
                check(
                  (await menu
                    .locator(`fieldset[data-mention-group="${group}"]`)
                    .count()) === 0,
                  `The disabled @ menu must not render the ${group} group.`,
                );
              }
              const artifactGroup = menu.locator(
                'fieldset[data-mention-group="artifacts-files"]',
              );
              await artifactGroup.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                ((await artifactGroup.textContent()) ?? "").includes(
                  "Hotplug Spec",
                ) ||
                  ((await artifactGroup.textContent()) ?? "").includes(
                    "hotplug-spec.md",
                  ),
                "Generic pinned artifacts must stay in the Artifacts & Files group while disabled.",
              );
              await clearComposer(page);
              await typeComposerText(page, "@implementer ship while disabled");
              await page.keyboard.press("Escape").catch(() => undefined);
              check(
                (await page.getByTestId("composer-task-packet").count()) ===
                  0 &&
                  (await page.getByTestId("task-packet-drawer").count()) === 0,
                "Typing @implementer while disabled must not open the Task Packet drawer.",
              );
              await clearComposer(page);
              const panel = await openWorkerFromContextPanel(page, workerId);
              check(
                (await panel
                  .getByLabel("Follow up with Agent Worker")
                  .count()) === 0 &&
                  (await panel
                    .getByTestId("worker-readonly-notice")
                    .count()) === 1,
                "Historical worker detail must remain read-only after the plugin is disabled.",
              );
              await closeReview(page);
            },
            { page },
          );

          await ctx.step(
            "S16-C06-S05",
            "Re-enabling braid.agent-team immediately restores the @ groups, Task Packet drawer and Follow-up",
            async ({ check }) => {
              await toggleAgentTeamPlugin(page, true);
              switchedOff = false;
              await typeComposerText(page, "@");
              const menu = page.getByRole("listbox", {
                name: "Skills and commands",
              });
              await menu.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              for (const group of [
                "team-agents",
                "playbooks",
                "agent-workers",
              ]) {
                await menu
                  .locator(`fieldset[data-mention-group="${group}"]`)
                  .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
                check(
                  (await menu
                    .locator(`fieldset[data-mention-group="${group}"]`)
                    .count()) === 1,
                  `Re-enabling must restore the ${group} @ menu group.`,
                );
              }
              await clearComposer(page);
              await typeComposerText(page, "@implementer restored dispatch");
              const capsule = page.getByTestId("task-packet-capsule");
              await capsule.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              await capsule.click();
              const drawer = page.getByRole("dialog", { name: "Task Packet" });
              await drawer.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              check(
                ((await drawer.textContent()) ?? "").includes(
                  "Artifact: Hotplug Spec",
                ),
                "The restored Task Packet drawer must link pinned artifacts again.",
              );
              await page.keyboard.press("Escape");
              await drawer.waitFor({
                state: "hidden",
                timeout: DEFAULT_TIMEOUT,
              });
              await clearComposer(page);
              const panel = await openWorkerFromContextPanel(page, workerId);
              await panel
                .getByLabel("Follow up with Agent Worker")
                .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
              check(
                await panel
                  .getByLabel("Follow up with Agent Worker")
                  .isEnabled(),
                "Re-enabling must restore the worker Follow-up input.",
              );
              await closeReview(page);
            },
            { page },
          );
        } finally {
          if (switchedOff) {
            await toggleAgentTeamPlugin(page, true).catch(() => undefined);
          }
        }
      },
    }),
  ],
});
