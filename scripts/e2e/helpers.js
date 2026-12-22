// Stable UI and host primitives shared by every suite.
//
// Suites own their scenario code; this module only holds operations that were
// already proven against the workbench: pairing, project registration, thread
// selection, the composer cascade, review panels, authenticated API reads and
// the raw JSON-RPC escape hatch.

import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  assertNoBrowserToken,
  DEFAULT_TIMEOUT,
  LONG_TIMEOUT,
} from "./suite-context.js";

export { assertNoBrowserToken, DEFAULT_TIMEOUT, LONG_TIMEOUT };

/** Fills the pairing dialog and waits for it to disappear. */
export async function pairThroughUi(page, pairingCode) {
  const input = page.locator("#pairing-code");
  await input.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await input.fill(pairingCode);
  await page.getByRole("button", { name: "Pair" }).click();
  await page.waitForFunction(() => !document.querySelector("#pairing-code"), {
    timeout: DEFAULT_TIMEOUT,
  });
}

/** Waits until the paired workbench shell is interactive. */
export async function waitForWorkbench(page) {
  await page
    .getByRole("button", { name: "Search threads", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await page
    .getByRole("textbox", { name: "Message" })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT })
    .catch(() => undefined);
}

/** Opens the primary workbench page with the run token installed. */
export async function openWorkbench(ctx, { host, viewport } = {}) {
  const page = await ctx.newPage({ host, viewport });
  const target = host ?? ctx.sandbox.primaryHost;
  await page.goto(target.baseUrl, { waitUntil: "networkidle" });
  await waitForWorkbench(page);
  return page;
}

/** Reads a same-origin authenticated HTTP projection through the browser. */
export async function apiJson(page, urlPath) {
  return page.evaluate(async (target) => {
    const response = await fetch(target, { credentials: "same-origin" });
    if (!response.ok) {
      throw new Error(`${target} returned HTTP ${response.status}`);
    }
    return response.json();
  }, urlPath);
}

/** Sends one command over a fresh same-origin JSON-RPC socket. */
export async function rawRpc(page, method, params) {
  return page.evaluate(
    ({ name, args }) =>
      new Promise((resolve, reject) => {
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("raw RPC timeout"));
        }, 20_000);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e",
                protocol_version: 3,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: name,
                params: args,
              }),
            );
          } else if (frame.id === 2) {
            clearTimeout(timer);
            socket.close();
            resolve(frame.result ?? frame.error);
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("raw RPC socket error"));
        };
      }),
    { name: method, args: params },
  );
}

/** Sends one command and requires an accepted receipt. */
export async function acceptedCommandData(page, method, params) {
  const result = await rawRpc(page, method, params);
  const record = result !== null && typeof result === "object" ? result : {};
  if (record.error !== undefined && record.error !== null) {
    throw new Error(
      `${method} was rejected: ${JSON.stringify(record.error ?? record)}`,
    );
  }
  if (record.status !== "accepted" && record.status !== "already_accepted") {
    throw new Error(
      `${method} answered ${String(record.status)}: ${JSON.stringify(record.error ?? record)}`,
    );
  }
  return record.data;
}

/** Creates one thread through the host RPC and returns its committed row. */
export async function createThreadViaRpc(page, projectId, title) {
  const data = await acceptedCommandData(page, "thread_create", {
    project_id: projectId,
    title,
    provider: "codex",
    model: "",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
  });
  const record = data !== null && typeof data === "object" ? data : {};
  const thread = typeof record.thread_id === "string" ? record : record.thread;
  if (!thread || typeof thread.thread_id !== "string") {
    throw new Error(`thread_create("${title}") returned no thread identity.`);
  }
  return thread;
}

/** Lists the projects the host knows. */
export async function projects(page) {
  const response = await apiJson(page, "/api/projects");
  return Array.isArray(response) ? response : response.projects;
}

/** Looks one project up by its display name. */
export async function projectByName(page, name) {
  const list = await projects(page);
  return list.find((project) => project.name === name) ?? null;
}

/** Returns one project's id, failing when it is absent. */
export async function projectIdByName(page, name) {
  const found = await projectByName(page, name);
  if (!found) throw new Error(`Project "${name}" was not found on the host.`);
  return found.project_id;
}

export async function workspacesOf(page, projectId) {
  const response = await apiJson(page, `/api/projects/${projectId}/workspaces`);
  return Array.isArray(response) ? response : response.workspaces;
}

/** Thread cards whose accessible title is exactly `title`. */
export function cardByTitle(page, title) {
  return page.locator(
    `[data-thread-card][aria-label=${JSON.stringify(title)}]`,
  );
}

/** The project header row that owns one project's threads. */
export function projectFolder(page, name) {
  return page.locator(`[data-folder-header][aria-label="${name}"]`);
}

/** Thread cards inside one project group. */
export function projectGroupCards(page, projectName) {
  return projectFolder(page, projectName)
    .locator("xpath=ancestor::li[1]")
    .locator("[data-thread-card]");
}

/** Opens the shared Add Project flow from the sidebar Add project button. */
export async function openNewProjectDialog(page) {
  const addButton = page.getByRole("button", {
    name: "Add project",
    exact: true,
  });
  await addButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await addButton.click();
  const dialog = page.getByRole("dialog", { name: "Add project" });
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Opens the Add Project modal on the existing-folder registration view. */
export async function openExistingProjectDialog(page) {
  const dialog = await openNewProjectDialog(page);
  await dialog
    .getByRole("option")
    .filter({ hasText: /Local folder/i })
    .first()
    .click();
  await dialog
    .getByRole("heading", { name: "Add existing project", exact: true })
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/** Escapes a project name for a regular expression prefix match. */
function namePattern(name) {
  return new RegExp(name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
}

/** Reads the composer project trigger's current label, if it is mounted. */
async function projectTriggerLabel(page) {
  const trigger = page.locator('button[aria-label="Project"]').first();
  if ((await trigger.count()) === 0) return null;
  return ((await trigger.textContent()) ?? "").trim();
}

/** Chooses one project inside the "Choose project" modal. */
export async function chooseProjectInPicker(page, projectName) {
  const picker = page.getByRole("dialog", { name: "Choose project" });
  if (!(await picker.isVisible().catch(() => false))) return false;
  const option = picker
    .getByRole("option")
    .filter({ hasText: namePattern(projectName) })
    .first();
  await option.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await option.click();
  await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  return true;
}

/**
 * Leaves a thread detail view (or an empty host) for a composer draft.
 * The draft belongs to `projectName` when one is named.
 */
export async function ensureDraft(page, projectName) {
  const textbox = page.getByRole("textbox", { name: "Message" });
  if (await textbox.isVisible().catch(() => false)) return textbox;
  const picker = page.getByRole("dialog", { name: "Choose project" });
  if (!(await picker.isVisible().catch(() => false))) {
    await newThreadButton(page).click();
  }
  if (await picker.isVisible().catch(() => false)) {
    await chooseProjectInPicker(page, projectName ?? "No Project");
  }
  await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return textbox;
}

/** Leaves a thread detail view for the home draft composer. */
export async function ensureDraftView(page) {
  if ((await page.locator('button[aria-label="Project"]').count()) === 0) {
    await ensureDraft(page);
  }
}

/** Selects a project through the composer's project menu. */
export async function chooseProject(page, name) {
  const trigger = page.locator('button[aria-label="Project"]').first();
  if ((await trigger.count()) === 0 || (await trigger.isDisabled())) {
    const picker = page.getByRole("dialog", { name: "Choose project" });
    if (!(await picker.isVisible().catch(() => false))) {
      await newThreadButton(page).click();
    }
    if (await picker.isVisible().catch(() => false)) {
      await chooseProjectInPicker(page, name);
    }
    return;
  }
  await trigger.click();
  const picker = page.getByRole("listbox", { name: "Projects" });
  await picker.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await picker
    .getByRole("option")
    .filter({ hasText: namePattern(name) })
    .first()
    .click();
  await page.waitForFunction(
    (wanted) =>
      document
        .querySelector('button[aria-label="Project"]')
        ?.textContent?.trim() === wanted,
    name,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Selects a project by clicking its sidebar folder header. */
export async function selectProject(page, name) {
  const row = projectFolder(page, name);
  await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const selected = (await projectTriggerLabel(page)) === name;
  if (!selected) {
    await chooseProject(page, name);
  }
  const expanded = (await row.getAttribute("aria-expanded")) === "true";
  if (!expanded) await row.click();
  await page.waitForFunction(
    (projectName) =>
      document
        .querySelector(`[data-folder-header][aria-label="${projectName}"]`)
        ?.getAttribute("aria-expanded") === "true" &&
      document
        .querySelector('button[aria-label="Project"]')
        ?.textContent?.trim() === projectName,
    name,
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Registers an existing directory through the Add Project dialog. */
export async function createProjectThroughUi(page, name, rootPath) {
  if (path.basename(rootPath) !== name) {
    throw new Error(
      `Project "${name}" must be registered from a directory with that name: ${rootPath}`,
    );
  }
  const dialog = await openExistingProjectDialog(page);
  await dialog.locator("#add-project-path").fill(rootPath);
  await dialog
    .getByRole("button", { name: "Create project", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
  await selectProject(page, name);
}

/** Navigates one remote directory listing entry. */
export async function navigateRemoteDirectory(page, name) {
  const entry = page
    .locator('section[aria-label="Remote directories"] li button')
    .filter({ hasText: name })
    .first();
  await entry.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await entry.click();
}

/** Registers a directory through the remote directory browser. */
export async function createProjectViaRemoteBrowser(page, home, rootPath) {
  const dialog = await openExistingProjectDialog(page);
  await dialog.getByRole("button", { name: "Browse" }).click();
  await page
    .locator('section[aria-label="Remote directories"]')
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  const rootEntry = page
    .locator('section[aria-label="Remote directories"] li button')
    .filter({ hasText: path.basename(home) })
    .first();
  if ((await rootEntry.count()) > 0) await rootEntry.click();
  for (const segment of path
    .relative(home, rootPath)
    .split(path.sep)
    .filter(Boolean)) {
    await navigateRemoteDirectory(page, segment);
  }
  await page.getByRole("button", { name: "Select this folder" }).click();
  return dialog;
}

/** Creates one project if the host does not already know it. */
export async function ensureProject(ctx, page, { name, root }) {
  const existing = await projectByName(page, name);
  if (existing) return existing;
  await createProjectThroughUi(page, name, root);
  const created = await projectByName(page, name);
  if (!created) throw new Error(`Project "${name}" was not persisted.`);
  ctx.state.projects.set(name, created);
  return created;
}

/** Opens the primary workbench and guarantees `e2e-repo` exists. */
export async function ensureBaseline(ctx) {
  const page = await openWorkbench(ctx);
  await ensureProject(ctx, page, {
    name: "e2e-repo",
    root: ctx.sandbox.repoRoot,
  });
  const repoProject = await projectByName(page, "e2e-repo");
  ctx.state.projects.set("e2e-repo", repoProject);
  return page;
}

/** The sidebar toolbar's New Thread control, stable across drafts. */
export function newThreadButton(page) {
  return page
    .getByTestId("sidebar-toolbar")
    .getByRole("button", { name: "New Thread", exact: true })
    .first();
}

/** Opens a fresh New Thread draft for one named project. */
export async function startNewThread(page, projectName) {
  const wanted =
    projectName ?? (await projectTriggerLabel(page)) ?? "No Project";
  await newThreadButton(page).click();
  const picker = page.getByRole("dialog", { name: "Choose project" });
  if (await picker.isVisible().catch(() => false)) {
    await chooseProjectInPicker(page, wanted);
  }
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return textbox;
}

/** Creates a fresh draft thread in the composer's selected project. */
export async function newDraftThread(page) {
  return ensureDraft(page);
}

/** Starts a thread through the composer and waits for the committed row. */
export async function createThreadThroughUi(page, workspaceMode = "auto") {
  const textbox = await ensureDraft(page);
  if (workspaceMode === "worktree") {
    await page.getByRole("button", { name: "Branch", exact: true }).click();
    const picker = page.getByRole("dialog", { name: "Branch picker" });
    await picker.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    const toggle = picker.getByRole("menuitemcheckbox", {
      name: /Isolated Worktree/i,
    });
    await toggle.click();
    await picker.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
    await page
      .locator('[data-testid="draft-worktree-tag"]')
      .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  }
  await textbox.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  return textbox;
}

/** Selects the deterministic Codex agent and model in the composer cascade. */
export async function selectCodexModel(page) {
  await page.locator("#composer-model").click();
  const agents = page.getByRole("listbox", { name: "Agents" });
  await agents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await agents.getByRole("option", { name: "Codex", exact: true }).click();
  await page
    .getByRole("listbox", { name: "Models" })
    .getByRole("option", { name: "GPT-6-Luna", exact: true })
    .click();
  // Models with thinking effort keep the cascade open for an effort pick; close
  // it cleanly so the next composer action is never intercepted by the popover.
  const effort = page.getByRole("listbox", { name: "Thinking effort" });
  if (await effort.isVisible().catch(() => false)) {
    await page.keyboard.press("Escape");
    await agents
      .waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT })
      .catch(() => undefined);
  }
}

/** Selects a named agent in the cascade. */
export async function selectAgent(page, name) {
  await page.locator("#composer-model").click();
  const agents = page.getByRole("listbox", { name: "Agents" });
  await agents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await agents.getByRole("option", { name, exact: true }).click();
}

/** Submits the composer form with its send button. */
export async function submitViaForm(page, text, shortcut = false) {
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.fill(text);
  if (shortcut) {
    await textbox.press("Control+Enter");
    return;
  }
  const submit = page.locator(
    "form:has([role='textbox'][aria-label='Message']) button[type='submit']",
  );
  await submit.click();
}

/** Waits until the thread workspace is idle again. */
export async function waitForThreadIdle(page, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    () => {
      const section = document.querySelector(
        'section[aria-label="Thread workspace"]',
      );
      if (
        section &&
        Array.from(section.querySelectorAll("span,div")).some(
          (element) => element.textContent?.trim() === "Idle",
        )
      ) {
        return true;
      }
      const form = document.querySelector(
        "form:has([role='textbox'][aria-label='Message'])",
      );
      if (!form) return false;
      return (
        form.querySelector('button[aria-label="Stop"]') === null &&
        form.querySelector('button[aria-label="Stopping"]') === null &&
        form.querySelector(
          'button[aria-label="Send"], button[aria-label="Start in New Worktree"]',
        ) !== null
      );
    },
    undefined,
    { timeout },
  );
}

/** Waits until the page body contains a literal or regular expression. */
export async function waitForBodyText(page, text, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    (needle) => {
      const body = document.body?.textContent ?? "";
      return needle instanceof RegExp
        ? needle.test(body)
        : body.includes(needle);
    },
    text,
    { timeout },
  );
}

export async function helloCount(page) {
  return page.evaluate(
    () => (document.body?.textContent.match(/hello from fake/g) ?? []).length,
  );
}

export async function waitHello(page, minimum, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    (target) =>
      (document.body?.textContent.match(/hello from fake/g) ?? []).length >=
      target,
    minimum,
    { timeout },
  );
}

/** Selects the nth thread of the currently expanded project. */
export async function selectThread(page, index = 0) {
  const buttons = page
    .locator('[data-folder-header][aria-expanded="true"]')
    .first()
    .locator("xpath=ancestor::li[1]")
    .locator("[data-thread-card] > button");
  await buttons
    .nth(index)
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await buttons.nth(index).click();
}

/** Opens the review drawer on its Diff or Files tab. */
export async function openReview(page, tab = "diff") {
  const triggerName = tab === "files" ? "Files" : "Review";
  const shortcutId =
    tab === "files"
      ? "session-context-shortcut-files"
      : "session-context-changes-open";
  const panel = page.getByRole("region", { name: "Workbench panel" });
  const tabButton = page.getByRole("tab", {
    name: new RegExp(`^${triggerName}$`, "i"),
  });
  const shortcut = page.locator(`[data-testid="${shortcutId}"]`);
  // A restored workbench tab opens the lazy panel asynchronously after a
  // reload, so wait for either the panel or a visible context shortcut before
  // deciding which entry point to use.
  const deadline = Date.now() + DEFAULT_TIMEOUT;
  while (Date.now() < deadline) {
    if (await panel.isVisible().catch(() => false)) {
      break;
    }
    if (
      (await shortcut.isVisible().catch(() => false)) &&
      (await shortcut.isEnabled().catch(() => false))
    ) {
      await shortcut.click();
      break;
    }
    await delay(50);
  }
  await panel.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  if ((await tabButton.count()) === 0) {
    const trigger = panel
      .getByRole("button", { name: "New workbench tab", exact: true })
      .first();
    await trigger.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await trigger.click();
    const item = page
      .getByRole("menuitem", { name: triggerName, exact: true })
      .first();
    await item.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
    await item.click();
  }
  await tabButton.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await tabButton.click();
}

export async function closeReview(page) {
  const closePanel = page.getByRole("button", {
    name: "Close panel",
    exact: true,
  });
  if ((await closePanel.count()) > 0 && (await closePanel.isVisible())) {
    await closePanel.click();
  }
}

/**
 * Opens Settings and returns the dialog. Settings opens on Appearance, and a
 * dialog that is already open is reused instead of clicking the covered gear.
 */
export async function openSettings(page) {
  const dialog = page.getByRole("dialog", { name: "Settings" });
  if (!(await dialog.isVisible().catch(() => false))) {
    await page.getByRole("button", { name: "Settings" }).click();
  }
  await dialog.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/**
 * Opens Settings on one left-nav category, whose button label is the category
 * name, and returns the dialog once that entry reports `aria-current="page"`.
 */
export async function openSettingsCategory(page, label) {
  const dialog = await openSettings(page);
  const nav = dialog.getByRole("navigation", { name: "Settings categories" });
  const entry = nav.getByRole("button", { name: label, exact: true });
  await entry.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await entry.click();
  await nav
    .locator('button[aria-current="page"]')
    .filter({ hasText: label })
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  return dialog;
}

/**
 * Sets one project's auto-worktree policy through the Settings dialog.
 *
 * The row renders the checkbox as a visually hidden input under a switch
 * graphic, so the click goes to its wrapping label, which is what an operator
 * presses.
 */
export async function setAutoWorktree(page, projectName, enabled) {
  const dialog = await openSettingsCategory(page, "Projects");
  const label = `Auto worktree for ${projectName}`;
  const checkbox = dialog.getByRole("checkbox", { name: label, exact: true });
  await checkbox.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  if ((await checkbox.isChecked()) !== enabled) {
    await checkbox.locator("xpath=..").click();
  }
  await dialog.getByRole("button", { name: "Close settings" }).click();
  await dialog.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
}

/** Reads one permission entry's checked state from the composer menus. */
export async function readPermission(page, label) {
  await page
    .getByRole("button", { name: /permissions/i })
    .first()
    .click();
  const role = label === "Plan mode" ? "menuitemcheckbox" : "menuitemradio";
  const entry = page.getByRole(role, { name: label, exact: true });
  const checked = (await entry.getAttribute("aria-checked")) === "true";
  await page.keyboard.press("Escape");
  return checked;
}

/** Toggles one permission entry in the composer menus. */
export async function setPermission(page, label, checked) {
  await page
    .getByRole("button", { name: /permissions/i })
    .first()
    .click();
  const role = label === "Plan mode" ? "menuitemcheckbox" : "menuitemradio";
  const target = label === "Full Access" && !checked ? "Supervised" : label;
  const entry = page.getByRole(role, { name: target, exact: true });
  const current = (await entry.getAttribute("aria-checked")) === "true";
  if (label === "Full Access" || current !== checked) {
    await entry.click();
  } else {
    await page.keyboard.press("Escape");
  }
}

/** Waits until the thread has at least one committed checkpoint. */
export async function waitForCheckpoint(
  page,
  projectId,
  timeout = LONG_TIMEOUT,
) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const response = await apiJson(page, `/api/projects/${projectId}/threads`);
    const threads = Array.isArray(response) ? response : response.threads;
    for (const thread of threads) {
      const checkpoints = await apiJson(
        page,
        `/api/threads/${thread.thread_id}/checkpoints`,
      );
      const rows = Array.isArray(checkpoints)
        ? checkpoints
        : checkpoints.checkpoints;
      if (rows.length > 0) return rows;
    }
    await delay(200);
  }
  throw new Error(`No checkpoint appeared for project ${projectId}`);
}

/** Resolves when the server publishes a workspace_files_changed event. */
export async function watcherEventPromise(page, threadId, timeout = 30_000) {
  return page.evaluate(
    ({ id, limit }) =>
      new Promise((resolve, reject) => {
        window.__watcherSubscribed = false;
        const scheme = location.protocol === "https:" ? "wss" : "ws";
        const socket = new WebSocket(`${scheme}://${location.host}/ws/rpc`, [
          "braid.v1",
        ]);
        const timer = setTimeout(() => {
          socket.close();
          reject(new Error("workspace watcher event timeout"));
        }, limit);
        socket.onopen = () =>
          socket.send(
            JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "session.hello",
              params: {
                client_name: "e2e-watcher",
                protocol_version: 3,
                min_compatible_protocol: 1,
              },
            }),
          );
        socket.onmessage = (event) => {
          const frame = JSON.parse(event.data);
          if (frame.id === 1 && frame.result) {
            socket.send(
              JSON.stringify({
                jsonrpc: "2.0",
                id: 2,
                method: "thread.subscribe",
                params: { thread_id: id, last_seq: 0 },
              }),
            );
          } else if (frame.id === 2 && frame.result) {
            window.__watcherSubscribed = true;
          } else if (
            frame.method === "braid.event" &&
            frame.event?.type === "workspace_files_changed"
          ) {
            clearTimeout(timer);
            socket.close();
            resolve(frame.event.workspace_id);
          }
        };
        socket.onerror = () => {
          clearTimeout(timer);
          reject(new Error("workspace watcher socket error"));
        };
      }),
    { id: threadId, limit: timeout },
  );
}

/** Clears live PTYs left by terminal scenarios. */
export async function closeRunningPtySessions(page, workspaceId) {
  const target = `/api/workspaces/${workspaceId}/pty`;
  const live = ((await apiJson(page, target)).sessions ?? []).filter(
    (session) => session.status !== "exited",
  );
  for (const session of live) {
    await page.evaluate(async (sessionId) => {
      const response = await fetch(
        `/api/pty/${encodeURIComponent(sessionId)}`,
        { method: "DELETE", credentials: "same-origin" },
      );
      if (!response.ok) {
        throw new Error(`close PTY ${sessionId}: HTTP ${response.status}`);
      }
    }, session.session_id);
  }
}

/** Reads a download body as UTF-8 text, working for local and remote browsers. */
export async function readDownload(download) {
  const failure = await download.failure();
  if (failure !== null) throw new Error(`Download failed: ${failure}`);
  const { mkdtempSync, readFileSync, rmSync } = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const dir = mkdtempSync(path.join(tmpdir(), "braid-e2e-download-"));
  const file = path.join(dir, download.suggestedFilename() || "download.bin");
  try {
    await download.saveAs(file);
    return readFileSync(file, "utf8");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
