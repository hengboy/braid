// Suite S14 — workspace isolation surfaces.
//
// Exercises the session workspace-isolation UI end to end: draft composer path
// capsules and host preflight, the draft Authorized Paths & Capabilities modal
// reached through the composer Access Scope popover, the created-session bottom
// Access Scope popover with its RO/RW toggle, Signing & Keys switch and isolation escape
// hatch, and the graded path_access / ssh_access approval cards. The approval
// cards need pending rows the fake providers cannot raise, so the last case
// seeds them through the host's own SQLite schema, mirroring the S06 seed.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, realpathSync, writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  apiJson,
  createProjectThroughUi,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  helloCount,
  LONG_TIMEOUT,
  projectByName,
  projectIdByName,
  rawRpc,
  selectCodexModel,
  selectProject,
  startNewThread,
  submitViaForm,
  waitForThreadIdle,
  waitHello,
  workspacesOf,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const SEED_THREAD_ID = "thread-s14-approvals";
const SSH_COMMAND = 'ssh node4 "tail -n 50 /var/log/error.log"';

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

/** Polls an async predicate until it holds, failing with a named timeout. */
async function waitUntil(predicate, description, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (await predicate()) return;
    await delay(100);
  }
  throw new Error(`Timed out waiting for ${description}`);
}

/** Reads one thread's effective access scope through a fresh raw RPC. */
async function currentAccessScope(page, threadId) {
  const result = await rawRpc(page, "thread_access_scope_get", {
    thread_id: threadId,
  });
  if (
    result &&
    typeof result === "object" &&
    result.error !== undefined &&
    result.error !== null
  ) {
    throw new Error(
      `thread_access_scope_get was rejected: ${JSON.stringify(result.error)}`,
    );
  }
  const scope =
    result && Array.isArray(result.grants)
      ? result
      : result && result.data && Array.isArray(result.data.grants)
        ? result.data
        : null;
  if (!scope) {
    throw new Error(
      `thread_access_scope_get returned no scope: ${JSON.stringify(result)}`,
    );
  }
  return scope;
}

/** Polls a thread's scope until `predicate(scope)` holds. */
async function waitForScope(page, threadId, predicate, description) {
  let latest = null;
  const deadline = Date.now() + LONG_TIMEOUT;
  while (Date.now() < deadline) {
    latest = await currentAccessScope(page, threadId);
    if (predicate(latest)) return latest;
    await delay(150);
  }
  throw new Error(
    `Timed out waiting for ${description}; last scope: ${JSON.stringify(latest)}`,
  );
}

/** Pending approvals of one thread from a fresh `thread_subscribe` snapshot. */
async function pendingApprovals(page, threadId) {
  const snapshot = await rawRpc(page, "thread_subscribe", {
    thread_id: threadId,
    last_seq: 0,
  });
  const rows = Array.isArray(snapshot?.approvals) ? snapshot.approvals : [];
  return rows.filter((approval) => approval.status === "pending").length;
}

/** Waits until the raw pending-approval count reaches `expected`. */
async function waitForPendingCount(
  page,
  threadId,
  expected,
  timeout = LONG_TIMEOUT,
) {
  let latest = -1;
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    latest = await pendingApprovals(page, threadId);
    if (latest === expected) return;
    await delay(150);
  }
  throw new Error(
    `Expected ${expected} pending approvals for ${threadId}, last saw ${latest}`,
  );
}

/** One path-access approval card located by the path it renders. */
function pathApprovalCard(page, targetPath) {
  return page
    .locator("pre")
    .filter({ hasText: targetPath })
    .first()
    .locator(
      'xpath=ancestor::*[.//*[normalize-space(.)="Outside workspace path access"]][1]',
    );
}

/** The SSH-access approval card. */
function sshApprovalCard(page) {
  return page
    .getByText("SSH agent access", { exact: true })
    .first()
    .locator(
      'xpath=ancestor::*[.//button[normalize-space(.)="Allow SSH agent for this session"]][1]',
    );
}

/** Clicks the composer form's own submit control without refilling the text. */
async function clickComposerSubmit(page) {
  const submit = page.locator(
    "form:has([role='textbox'][aria-label='Message']) button[type='submit']",
  );
  await submit.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await submit.click();
}

/** Registers e2e-plain once so the modal's Registered Projects section is populated. */
async function ensurePlainProject(ctx, page) {
  if ((await projectByName(page, "e2e-plain")) === null) {
    await createProjectThroughUi(page, "e2e-plain", ctx.sandbox.plainRoot);
  }
}

/** True when the `sqlite3` client is on PATH; the seed helpers need it. */
function sqliteAvailable() {
  return spawnSync("sqlite3", ["-version"], { encoding: "utf8" }).status === 0;
}

/**
 * Runs one SQL script against the host's database. The idle host keeps its
 * writer connection open, so a bounded busy retry replaces a fatal lock error.
 */
function runSeedSql(home, sql) {
  if (!sqliteAvailable()) {
    throw new Error(
      "Seeding host rows needs the `sqlite3` CLI on PATH; install it or run these cases on a machine that has it.",
    );
  }
  const db = path.join(home, ".braid", "braid.db");
  if (!existsSync(db)) {
    throw new Error(`Host database missing: ${db}`);
  }
  let lastError = "";
  for (let attempt = 0; attempt < 12; attempt += 1) {
    const result = spawnSync("sqlite3", [db], { input: sql, encoding: "utf8" });
    if (result.status === 0) return;
    lastError = `${result.stderr ?? ""}${result.stdout ?? ""}`.trim();
    spawnSync("sleep", ["0.25"]);
  }
  throw new Error(`SQL seed failed: ${lastError}`);
}

/** Doubles single quotes so a value is safe inside one SQL string literal. */
function sqlText(value) {
  return String(value).replace(/'/g, "''");
}

/**
 * Seeds one waiting thread with a waiting turn and three pending approvals: two
 * graded `path_access` requests and one `ssh_access` capability upgrade.
 */
function seedApprovalThread(
  home,
  { projectId, workspaceId, threadId, orderPath, deniedPath },
) {
  const now = Date.now();
  const turnId = `${threadId}-turn-1`;
  const pathRequest = (target) =>
    JSON.stringify({
      tool_name: "sandbox",
      command: null,
      payload: {
        path: target,
        operation: "read",
        reason: "permission denied",
        suggested_mode: "read_only",
      },
    });
  const sshRequest = JSON.stringify({
    tool_name: null,
    command: SSH_COMMAND,
    payload: {},
  });
  const sql = `
PRAGMA busy_timeout = 10000;
BEGIN IMMEDIATE;
DELETE FROM proj_session_path_grants WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_session_isolation_state WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_approvals WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_turns WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_threads WHERE thread_id = '${sqlText(threadId)}';
INSERT INTO proj_threads
  (thread_id, project_id, workspace_id, title, status, provider, provider_session_id,
   model, reasoning_effort, permission_mode, interaction_mode, queue_held,
   last_event_seq, updated_at, archived_at, forked_from_thread_id)
  VALUES ('${sqlText(threadId)}', '${sqlText(projectId)}', '${sqlText(workspaceId)}',
    'Seeded graded approvals', 'waiting_approval', 'codex', NULL, 'gpt-6-luna', 'medium',
    'supervised', 'normal', 0, 0, ${now}, NULL, NULL);
INSERT INTO proj_turns
  (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort,
   user_message_json, created_at, started_at, finished_at, error_code,
   error_message, assistant_message, tool_calls_json)
  VALUES ('${sqlText(turnId)}', '${sqlText(threadId)}', 1, 'waiting_approval',
    'codex', 'gpt-6-luna', 'medium',
    '{"text":"read outside files and use ssh","attachments":[]}', ${now}, ${now}, NULL,
    NULL, NULL, NULL, '[]');
INSERT INTO proj_approvals
  (approval_id, thread_id, turn_id, kind, status, request_json, created_at)
  VALUES ('approval-s14-path-order', '${sqlText(threadId)}', '${sqlText(turnId)}',
    'path_access', 'pending', '${sqlText(pathRequest(orderPath))}', ${now});
INSERT INTO proj_approvals
  (approval_id, thread_id, turn_id, kind, status, request_json, created_at)
  VALUES ('approval-s14-path-denied', '${sqlText(threadId)}', '${sqlText(turnId)}',
    'path_access', 'pending', '${sqlText(pathRequest(deniedPath))}', ${now + 1});
INSERT INTO proj_approvals
  (approval_id, thread_id, turn_id, kind, status, request_json, created_at)
  VALUES ('approval-s14-ssh', '${sqlText(threadId)}', '${sqlText(turnId)}',
    'ssh_access', 'pending', '${sqlText(sshRequest)}', ${now + 2});
COMMIT;
`;
  runSeedSql(home, sql);
}

export default defineSuite({
  id: "S14",
  title: "Workspace isolation",
  description:
    "Draft path capsules and preflight, the Authorized Paths modal reached from the composer bottom Access Scope popover and its grant tooltip, the created-session bottom Access Scope popover with RO/RW, revoke, Signing & Keys switch and the escape hatch, and graded path/SSH approval cards.",
  feature: "src/features/thread",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S14-C01",
      title: "Draft path preflight capsules and explicit confirmation",
      tags: ["core", "isolation"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const shareDir = path.join(ctx.sandbox.root, "external-share");
        const specPath = path.join(shareDir, "spec.md");
        mkdirSync(shareDir, { recursive: true });
        writeFileSync(specPath, "# External shared spec\n");
        const canonicalSpec = realpathSync(specPath);
        const draftText = `Please review ${canonicalSpec} before editing.`;
        let secondText = "";

        await ctx.step(
          "S14-C01-S01",
          "Typing a grantable external path raises an Allow RO capsule without opening the skills list",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            await startNewThread(page, "e2e-repo");
            const textbox = page.getByRole("textbox", { name: "Message" });
            await textbox.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await textbox.fill(draftText);
            await page
              .getByRole("button", { name: "Allow RO", exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const skills = page.getByRole("listbox", {
              name: "Skills and commands",
            });
            check(
              (await skills.count()) === 0 ||
                !(await skills.first().isVisible()),
              "Typing a path must not open the skills and commands listbox.",
            );
            const bodyText = await page.evaluate(
              () => document.body.textContent ?? "",
            );
            check(
              bodyText.includes(canonicalSpec) || bodyText.includes("spec.md"),
              "The detected path capsule must name the external path.",
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C01-S02",
          "Sending the text without Allow RO creates a thread with no path grant",
          async ({ check }) => {
            await selectCodexModel(page);
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            const helloBefore = await helloCount(page);
            await submitViaForm(page, draftText);
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            const thread = await waitForNewThread(page, projectId, known);
            const scope = await currentAccessScope(page, thread.thread_id);
            check(
              Array.isArray(scope.grants) && scope.grants.length === 0,
              `Typing an unconfirmed path must not grant access: ${JSON.stringify(scope.grants)}`,
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C01-S03",
          "Allowing RO and sending persists one read-only session grant for the canonical path",
          async ({ check }) => {
            await startNewThread(page, "e2e-repo");
            await selectCodexModel(page);
            const textbox = page.getByRole("textbox", { name: "Message" });
            await textbox.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            secondText = `Read ${canonicalSpec} and summarize it.`;
            await textbox.fill(secondText);
            const allow = page.getByRole("button", {
              name: "Allow RO",
              exact: true,
            });
            await allow.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await allow.click();
            await page
              .getByText("Read-only access for this session", {
                exact: true,
              })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            const helloBefore = await helloCount(page);
            await clickComposerSubmit(page);
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            const thread = await waitForNewThread(page, projectId, known);
            const scope = await waitForScope(
              page,
              thread.thread_id,
              (candidate) => candidate.grants.length === 1,
              "the confirmed path grant",
            );
            const grant = scope.grants[0];
            check(
              grant.canonical_path === canonicalSpec,
              `The grant must name the canonical path ${canonicalSpec}, saw ${grant.canonical_path}.`,
            );
            check(
              grant.access_mode === "read_only",
              `The composer confirmation must grant read_only, saw ${grant.access_mode}.`,
            );
            check(
              grant.scope === "session",
              `The grant must be session-scoped, saw ${grant.scope}.`,
            );
            if (grant.source !== undefined && grant.source !== null) {
              check(
                grant.source === "composer_ref",
                `The confirmed grant source must be composer_ref, saw ${grant.source}.`,
              );
            }
          },
          { page },
        );

        await ctx.step(
          "S14-C01-S04",
          "A credential path is blocked by host policy and offers no Allow RO",
          async ({ check }) => {
            await startNewThread(page, "e2e-repo");
            const textbox = page.getByRole("textbox", { name: "Message" });
            await textbox.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await textbox.fill("Please read ~/.ssh/id_ed25519 for the deploy.");
            await page
              .getByText("Blocked by host policy", { exact: true })
              .first()
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const allow = page.getByRole("button", {
              name: "Allow RO",
              exact: true,
            });
            check(
              (await allow.count()) === 0 || !(await allow.first().isVisible()),
              "A host-blocked path must not offer Allow RO.",
            );
            const bodyText = await page.evaluate(
              () => document.body.textContent ?? "",
            );
            check(
              bodyText.includes("Blocked by host policy"),
              "The blocked path capsule must name host policy.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S14-C02",
      title:
        "Draft Authorized Paths dialog, Access Scope popover states, revoke and Signing & Keys capability",
      tags: ["core", "isolation"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const canonicalPreset = realpathSync(ctx.sandbox.presetShare);
        const shareDir = path.join(ctx.sandbox.root, "external-share");
        const specPath = path.join(shareDir, "spec.md");
        mkdirSync(shareDir, { recursive: true });
        writeFileSync(specPath, "# External shared spec\n");
        const canonicalSpec = realpathSync(specPath);
        const grantButton = page.getByRole("button", {
          name: "Access Scope",
          exact: true,
        });
        const popover = page.locator(
          '[data-testid="composer-access-scope-popover"]',
        );
        const showDraftPopover = async () => {
          if ((await grantButton.getAttribute("aria-expanded")) !== "true") {
            await grantButton.click();
          }
          await popover.waitFor({
            state: "visible",
            timeout: DEFAULT_TIMEOUT,
          });
        };

        await ctx.step(
          "S14-C02-S01",
          "A fresh draft stays locked, has no isolation banner and opens the English Authorized Paths dialog",
          async ({ check }) => {
            await ensurePlainProject(ctx, page);
            await selectProject(page, "e2e-repo");
            await startNewThread(page, "e2e-repo");
            await grantButton.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const bodyText = await page.evaluate(
              () => document.body.textContent ?? "",
            );
            check(
              !bodyText.includes("工作区已隔离"),
              "The draft chrome must not carry a workspace-isolated tag.",
            );
            check(
              (await page
                .locator('[data-testid="isolation-disabled-banner"]')
                .count()) === 0,
              "A strict draft must not render the isolation-disabled banner.",
            );
            check(
              (await page
                .locator('[data-testid="sandbox-degraded-banner"]')
                .count()) === 0,
              "A working sandbox host must not render the sandbox-degraded banner.",
            );
            check(
              (await grantButton.locator('[data-icon="shield"]').count()) === 1,
              "A draft with no grants must show the shield icon.",
            );
            check(
              (await grantButton
                .locator('[data-icon="shield-alert"]')
                .count()) === 0,
              "A draft with no grants must not show the shield-alert icon.",
            );
            check(
              ((await grantButton.textContent()) ?? "").trim() === "",
              `A draft with no grants must not render a numeric count, saw ${JSON.stringify((await grantButton.textContent()) ?? "")}.`,
            );
            await showDraftPopover();
            const popoverText = (await popover.textContent()) ?? "";
            for (const expected of [
              "Access Scope",
              "Current session workspace",
              "RW · inherent",
              "Authorized Paths (0)",
              "Restricted to this session workspace only.",
            ]) {
              check(
                popoverText.includes(expected),
                `The draft Access Scope popover must show ${JSON.stringify(expected)}.`,
              );
            }
            check(
              (await popover
                .getByRole("button", { name: "More actions", exact: true })
                .count()) === 0,
              "A draft without a thread id must not show the overflow menu.",
            );
            check(
              !popoverText.includes("Disable isolation"),
              "A draft without a thread id must not show the escape hatch.",
            );
            await popover
              .getByRole("tab", { name: /Session Capabilities/ })
              .click();
            const capabilityText = (await popover.textContent()) ?? "";
            for (const expected of [
              "Signing & Keys",
              "Off: SSH and GPG agent signing are unavailable.",
            ]) {
              check(
                capabilityText.includes(expected),
                `The draft Session Capabilities tab must show ${JSON.stringify(expected)}.`,
              );
            }
            await popover
              .getByRole("button", { name: "Manage", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Authorized Paths & Capabilities",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            check(
              await dialog
                .getByText("Authorized Paths & Capabilities", { exact: true })
                .isVisible(),
              "The dialog title must be the English Authorized Paths & Capabilities.",
            );
            await dialog
              .getByText("Quick Presets", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await dialog
              .getByRole("button", { name: /E2E Preset/ })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await dialog
              .getByText("Registered Projects", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await dialog
              .getByRole("button", { name: /e2e-plain/ })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await dialog
              .getByText("Custom Path", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S14-C02-S02",
          "Preset and project cards, custom path preflight and the Signing & Keys capability toggle work in the draft",
          async ({ check }) => {
            const dialog = page.getByRole("dialog", {
              name: "Authorized Paths & Capabilities",
            });
            const presetCard = dialog.getByRole("button", {
              name: /E2E Preset/,
            });
            await presetCard.click();
            await waitUntil(
              async () =>
                (await presetCard.getAttribute("aria-pressed")) === "true",
              "the E2E Preset card to become pressed",
              DEFAULT_TIMEOUT,
            );
            const plainCard = dialog.getByRole("button", {
              name: /e2e-plain/,
            });
            await plainCard.click();
            await waitUntil(
              async () =>
                (await plainCard.getAttribute("aria-pressed")) === "true",
              "the e2e-plain card to become pressed",
              DEFAULT_TIMEOUT,
            );

            const customInput = dialog.getByRole("textbox", {
              name: "Custom path",
            });
            const addButton = dialog.getByRole("button", {
              name: "Add",
              exact: true,
            });
            await customInput.fill(canonicalSpec);
            await dialog
              .getByText("Will be added as RO", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              await addButton.isEnabled(),
              "Add must be enabled for a grantable custom path.",
            );
            await addButton.click();
            await waitUntil(
              async () => (await customInput.inputValue()) === "",
              "the custom path input to clear after Add",
              DEFAULT_TIMEOUT,
            );
            let dialogText = "";
            await waitUntil(
              async () => {
                dialogText = (await dialog.textContent()) ?? "";
                return /\b3\s+paths\s+authorized/.test(dialogText);
              },
              "three authorized paths after adding the custom path",
              DEFAULT_TIMEOUT,
            );

            await customInput.fill("~/.ssh/id_ed25519");
            await dialog
              .getByText(/Blocked by host policy/)
              .first()
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              await addButton.isDisabled(),
              "Add must stay disabled for a host-blocked custom path.",
            );

            const sshButton = dialog.getByRole("button", {
              name: /Signing & Keys/,
            });
            const sshText = (await sshButton.textContent()) ?? "";
            check(
              sshText.includes(
                "Off: SSH and GPG agent signing are unavailable.",
              ),
              `The Signing & Keys capability row must describe its disabled state: ${sshText}`,
            );
            await sshButton.click();
            await waitUntil(
              async () =>
                (await sshButton.getAttribute("aria-pressed")) === "true",
              "Signing & Keys to switch on",
              DEFAULT_TIMEOUT,
            );
            await dialog
              .getByRole("button", { name: "Done", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );

        await ctx.step(
          "S14-C02-S03",
          "The composer shows the shield icon and count, and the Access Scope popover revokes every grant",
          async ({ check }) => {
            await waitUntil(
              async () =>
                (await grantButton.locator('[data-icon="shield"]').count()) ===
                1,
              "the composer shield icon",
              DEFAULT_TIMEOUT,
            );
            check(
              ((await grantButton.textContent()) ?? "").trim() === "3",
              `The composer button must show the grant count 3, saw ${JSON.stringify((await grantButton.textContent()) ?? "")}.`,
            );
            await showDraftPopover();
            const revokeButtons = popover.locator(
              'button[aria-label^="Revoke "]',
            );
            await revokeButtons.first().waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await revokeButtons.count()) === 3,
              `The Access Scope popover must list one revoke control per grant, saw ${await revokeButtons.count()}.`,
            );
            let guard = 0;
            while ((await revokeButtons.count()) > 0 && guard < 10) {
              guard += 1;
              const before = await revokeButtons.count();
              await showDraftPopover();
              const target = revokeButtons.first();
              await target.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await target.click();
              await waitUntil(
                async () => (await revokeButtons.count()) < before,
                `the revoke count to drop below ${before}`,
                DEFAULT_TIMEOUT,
              );
            }
            check(
              (await revokeButtons.count()) === 0,
              "Every draft grant must be revocable from the Access Scope popover.",
            );
            await waitUntil(
              async () =>
                (await grantButton.locator('[data-icon="shield"]').count()) ===
                1,
              "the composer to return to the shield icon",
              DEFAULT_TIMEOUT,
            );
            check(
              (await grantButton
                .locator('[data-icon="shield-alert"]')
                .count()) === 0,
              "The shield-alert icon must not appear after revoking every grant.",
            );
            check(
              ((await grantButton.textContent()) ?? "").trim() === "",
              "The revoke-to-zero draft must not show a numeric count.",
            );
            await showDraftPopover();
            await waitUntil(
              async () =>
                ((await popover.textContent()) ?? "").includes(
                  "Restricted to this session workspace only.",
                ),
              "the Access Scope popover empty state after revoking every draft grant",
              DEFAULT_TIMEOUT,
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C02-S04",
          "Re-adding the preset with SSH persists both on the created thread",
          async ({ check }) => {
            await showDraftPopover();
            await popover
              .getByRole("button", { name: "Manage", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Authorized Paths & Capabilities",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const presetCard = dialog.getByRole("button", {
              name: /E2E Preset/,
            });
            await presetCard.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const sshButton = dialog.getByRole("button", {
              name: /Signing & Keys/,
            });
            check(
              (await sshButton.getAttribute("aria-pressed")) === "true",
              "The draft Signing & Keys capability must stay enabled after closing the dialog.",
            );
            await presetCard.click();
            await waitUntil(
              async () =>
                (await presetCard.getAttribute("aria-pressed")) === "true",
              "the E2E Preset card to become pressed again",
              DEFAULT_TIMEOUT,
            );
            await waitUntil(
              async () => {
                const text = (await dialog.textContent()) ?? "";
                return /\b1\s+paths\s+authorized/.test(text);
              },
              "one authorized preset path",
              DEFAULT_TIMEOUT,
            );
            await dialog
              .getByRole("button", { name: "Done", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await waitUntil(
              async () =>
                (await grantButton.locator('[data-icon="shield"]').count()) ===
                  1 && ((await grantButton.textContent()) ?? "").trim() === "1",
              "the composer to show one authorized path",
              DEFAULT_TIMEOUT,
            );

            await selectCodexModel(page);
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            const helloBefore = await helloCount(page);
            await submitViaForm(
              page,
              "hello with the draft preset and ssh capability",
            );
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            const thread = await waitForNewThread(page, projectId, known);
            const scope = await waitForScope(
              page,
              thread.thread_id,
              (candidate) =>
                candidate.grants.length === 1 &&
                candidate.ssh_agent_access === true,
              "the draft preset grant and Signing & Keys capability on the created thread",
            );
            const grant = scope.grants[0];
            check(
              grant.canonical_path === canonicalPreset,
              `The created thread must grant the canonical preset directory ${canonicalPreset}, saw ${grant.canonical_path}.`,
            );
            check(
              grant.is_directory === true,
              "The preset grant must be recorded as a directory.",
            );
            check(
              grant.access_mode === "read_only",
              `The preset grant must be read_only, saw ${grant.access_mode}.`,
            );
            check(
              grant.scope === "session",
              `The preset grant must be session-scoped, saw ${grant.scope}.`,
            );
            check(
              scope.ssh_agent_access === true,
              "The draft Signing & Keys capability must persist after thread_create.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S14-C03",
      title:
        "Created-session bottom Access Scope popover, RO/RW toggle, revoke, Signing & Keys switch and escape hatch",
      tags: ["core", "isolation"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const canonicalPreset = realpathSync(ctx.sandbox.presetShare);
        const trigger = page.getByRole("button", {
          name: "Access Scope",
          exact: true,
        });
        const popover = page.locator(
          '[data-testid="composer-access-scope-popover"]',
        );
        const showPopover = async () => {
          if ((await trigger.getAttribute("aria-expanded")) !== "true") {
            await trigger.click();
          }
          await popover.waitFor({
            state: "visible",
            timeout: DEFAULT_TIMEOUT,
          });
        };
        let threadId = "";

        await ctx.step(
          "S14-C03-S01",
          "A started Codex session renders the bottom Access Scope popover and the context panel no longer repeats it",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            await startNewThread(page, "e2e-repo");
            await selectCodexModel(page);
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            const helloBefore = await helloCount(page);
            await submitViaForm(page, "hello on an isolated session");
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            const thread = await waitForNewThread(page, projectId, known);
            threadId = thread.thread_id;

            const panel = page.locator('[data-testid="session-context-panel"]');
            await panel.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await page
                .locator('[data-testid="session-context-access-scope"]')
                .count()) === 0,
              "The session context panel must not render the removed Access Scope section.",
            );
            check(
              (await panel
                .getByText("Access Scope", { exact: true })
                .count()) === 0,
              "The session context panel must not repeat an Access Scope heading.",
            );

            await trigger.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const accessScopeButton = page.locator(
              '[data-testid="composer-access-scope-button"]',
            );
            check(
              (await accessScopeButton
                .locator('[data-icon="shield"]')
                .count()) === 1,
              "The composer Access Scope trigger must show the shield icon.",
            );
            check(
              (await accessScopeButton
                .locator('[data-icon="shield-alert"]')
                .count()) === 0,
              "A strict session must not show the shield-alert icon.",
            );
            check(
              ((await accessScopeButton.textContent()) ?? "").trim() === "",
              `A zero-grant trigger must not show a numeric count, saw ${JSON.stringify((await accessScopeButton.textContent()) ?? "")}.`,
            );

            await showPopover();
            check(
              await popover.isVisible(),
              "Clicking the Access Scope trigger must reveal the popover.",
            );
            const popoverText = (await popover.textContent()) ?? "";
            for (const expected of [
              "Access Scope",
              "Current session workspace",
              "RW · inherent",
              "Other sessions, $HOME and ~/.braid core state are blocked.",
              "Authorized Paths (0)",
              "Restricted to this session workspace only.",
            ]) {
              check(
                popoverText.includes(expected),
                `The session Access Scope popover must show ${JSON.stringify(expected)}.`,
              );
            }
            check(
              await popover
                .getByRole("button", { name: "Manage", exact: true })
                .isVisible(),
              "The Access Scope popover must offer Manage.",
            );
            check(
              await popover
                .getByRole("button", { name: "+ Add paths", exact: true })
                .isVisible(),
              "The Access Scope popover must offer + Add paths.",
            );
            await popover
              .getByRole("tab", { name: /Session Capabilities/ })
              .click();
            const capabilityText = (await popover.textContent()) ?? "";
            for (const expected of [
              "Signing & Keys",
              "Off: SSH and GPG agent signing are unavailable.",
            ]) {
              check(
                capabilityText.includes(expected),
                `The session Session Capabilities tab must show ${JSON.stringify(expected)}.`,
              );
            }
            const moreActions = popover.getByRole("button", {
              name: "More actions",
              exact: true,
            });
            check(
              await moreActions.isVisible(),
              "A persistent session must offer the overflow menu.",
            );
            await moreActions.click();
            check(
              await popover
                .getByRole("button", {
                  name: /Disable isolation \(escape hatch\)/,
                })
                .isVisible(),
              "A persistent session must show the escape hatch in the overflow menu.",
            );
            await moreActions.click();
            check(
              ((await accessScopeButton.textContent()) ?? "").trim() === "",
              "The persistent-thread trigger must not show a numeric grant count at zero grants.",
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C03-S02",
          "A quick-added preset lists in the bottom Access Scope popover, toggles RO to RW and back, and revokes to empty",
          async ({ check }) => {
            await showPopover();
            await popover
              .getByRole("button", { name: "Manage", exact: true })
              .click();
            const dialog = page.getByRole("dialog", {
              name: "Authorized Paths & Capabilities",
            });
            await dialog.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            const presetCard = dialog.getByRole("button", {
              name: /E2E Preset/,
            });
            await presetCard.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await presetCard.click();
            await waitUntil(
              async () =>
                (await presetCard.getAttribute("aria-pressed")) === "true",
              "the E2E Preset card to become pressed",
              DEFAULT_TIMEOUT,
            );
            await dialog
              .getByRole("button", { name: "Done", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await waitForScope(
              page,
              threadId,
              (candidate) => candidate.grants.length === 1,
              "the quick-added preset grant",
            );
            await showPopover();
            await waitUntil(
              async () => {
                const text = (await popover.textContent()) ?? "";
                return (
                  text.includes("Authorized Paths (1)") &&
                  text.includes(canonicalPreset)
                );
              },
              "the Access Scope popover to list the authorized preset path",
              DEFAULT_TIMEOUT,
            );

            const toggle = popover.getByRole("button", {
              name: `Toggle access mode for ${canonicalPreset}`,
              exact: true,
            });
            await toggle.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              ((await toggle.textContent()) ?? "").trim() === "RO",
              "A preset grant must start as read-only.",
            );
            await toggle.click();
            await waitUntil(
              async () => ((await toggle.textContent()) ?? "").trim() === "RW",
              "the grant toggle to show RW",
              DEFAULT_TIMEOUT,
            );
            let scope = await waitForScope(
              page,
              threadId,
              (candidate) =>
                candidate.grants.length === 1 &&
                candidate.grants[0].access_mode === "read_write",
              "the read_write scope",
            );
            check(
              scope.grants[0].canonical_path === canonicalPreset,
              "The toggled grant must still name the preset directory.",
            );
            await toggle.click();
            await waitUntil(
              async () => ((await toggle.textContent()) ?? "").trim() === "RO",
              "the grant toggle to return to RO",
              DEFAULT_TIMEOUT,
            );
            await waitForScope(
              page,
              threadId,
              (candidate) =>
                candidate.grants.length === 1 &&
                candidate.grants[0].access_mode === "read_only",
              "the read_only scope after toggling back",
            );

            const revoke = popover.getByRole("button", {
              name: `Revoke ${canonicalPreset}`,
              exact: true,
            });
            await revoke.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await revoke.click();
            scope = await waitForScope(
              page,
              threadId,
              (candidate) => candidate.grants.length === 0,
              "the empty grant list after revoking",
            );
            await showPopover();
            await waitUntil(
              async () =>
                ((await popover.textContent()) ?? "").includes(
                  "Restricted to this session workspace only.",
                ),
              "the Access Scope popover empty state after revoking",
              DEFAULT_TIMEOUT,
            );
            check(
              scope.grants.length === 0,
              "Revoking the only grant must leave zero grants.",
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C03-S03",
          "The popover Signing & Keys switch toggles signing access and the two-step escape hatch shows the disabled banner and restores strict isolation",
          async ({ check }) => {
            await showPopover();
            await popover
              .getByRole("tab", { name: /Session Capabilities/ })
              .click();
            const sshSwitch = popover.getByRole("switch", {
              name: "Signing & Keys",
              exact: true,
            });
            await sshSwitch.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await sshSwitch.getAttribute("aria-checked")) === "false",
              "Signing & Keys must start off for a strict session.",
            );
            check(
              ((await popover.textContent()) ?? "").includes(
                "Off: SSH and GPG agent signing are unavailable.",
              ),
              "The Signing & Keys section must describe its disabled state.",
            );
            await sshSwitch.click();
            await waitUntil(
              async () =>
                (await sshSwitch.getAttribute("aria-checked")) === "true",
              "the Signing & Keys switch to turn on",
              DEFAULT_TIMEOUT,
            );
            await waitForScope(
              page,
              threadId,
              (candidate) => candidate.ssh_agent_access === true,
              "ssh_agent_access enabled",
            );
            await sshSwitch.click();
            await waitUntil(
              async () =>
                (await sshSwitch.getAttribute("aria-checked")) === "false",
              "the Signing & Keys switch to turn off",
              DEFAULT_TIMEOUT,
            );
            await waitForScope(
              page,
              threadId,
              (candidate) => candidate.ssh_agent_access === false,
              "ssh_agent_access disabled",
            );

            await showPopover();
            const moreActions = popover.getByRole("button", {
              name: "More actions",
              exact: true,
            });
            await moreActions.click();
            const escapeButton = popover.getByRole("button", {
              name: /Disable isolation \(escape hatch\)/,
            });
            await escapeButton.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await escapeButton.click();
            await showPopover();
            const confirm = popover.getByRole("button", {
              name: /Confirm disable isolation/,
            });
            await confirm.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const cancel = popover.getByRole("button", {
              name: "Cancel",
              exact: true,
            });
            await cancel.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const banner = page.locator(
              '[data-testid="isolation-disabled-banner"]',
            );
            check(
              (await banner.count()) === 0,
              "The first escape-hatch click must only arm confirmation, not disable isolation.",
            );
            check(
              (await currentAccessScope(page, threadId)).isolation_mode !==
                "unrestricted_override",
              "The first escape-hatch click must not change the host scope.",
            );
            await cancel.click();
            await cancel.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            await showPopover();
            await escapeButton.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await banner.count()) === 0,
              "Cancelling the escape-hatch confirmation must not disable isolation.",
            );
            check(
              (await currentAccessScope(page, threadId)).isolation_mode !==
                "unrestricted_override",
              "Cancelling the escape-hatch confirmation must not change the host scope.",
            );

            await escapeButton.click();
            await showPopover();
            await confirm.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await confirm.click();
            await banner.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            check(
              ((await banner.textContent()) ?? "").includes(
                "Workspace isolation disabled",
              ),
              "The disabled banner must announce that workspace isolation is off.",
            );
            await waitForScope(
              page,
              threadId,
              (candidate) =>
                candidate.isolation_mode === "unrestricted_override",
              "the unrestricted override scope",
            );
            await waitUntil(
              async () =>
                (await trigger
                  .locator('[data-icon="shield-alert"]')
                  .count()) === 1,
              "the trigger to show the shield-alert icon",
              DEFAULT_TIMEOUT,
            );
            await showPopover();
            await waitUntil(
              async () =>
                ((await popover.textContent()) ?? "").includes("Unrestricted"),
              "the Access Scope popover Unrestricted badge",
              DEFAULT_TIMEOUT,
            );
            await moreActions.click();
            await popover
              .getByRole("button", { name: /Restore workspace isolation/ })
              .click();
            await banner.waitFor({
              state: "hidden",
              timeout: LONG_TIMEOUT,
            });
            await waitForScope(
              page,
              threadId,
              (candidate) => candidate.isolation_mode === "strict",
              "strict isolation after restore",
            );
            await waitUntil(
              async () =>
                (await trigger.locator('[data-icon="shield"]').count()) === 1,
              "the trigger to return to the shield icon",
              DEFAULT_TIMEOUT,
            );
            await showPopover();
            await moreActions.click();
            await popover
              .getByRole("button", {
                name: /Disable isolation \(escape hatch\)/,
              })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S14-C04",
      title: "Graded path_access and ssh_access approval cards via SQLite seed",
      tags: ["core", "isolation", "hitl"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const approvalsDir = path.join(ctx.sandbox.root, "external-approvals");
        mkdirSync(approvalsDir, { recursive: true });
        const orderFile = path.join(approvalsDir, "order.proto");
        const deniedFile = path.join(approvalsDir, "denied.txt");
        writeFileSync(orderFile, 'syntax = "proto3";\n');
        writeFileSync(deniedFile, "not for this session\n");
        const canonicalDir = realpathSync(approvalsDir);
        const canonicalOrder = realpathSync(orderFile);
        const canonicalDenied = realpathSync(deniedFile);
        let orderCard = null;
        let deniedCard = null;
        let sshCard = null;

        await ctx.step(
          "S14-C04-S01",
          "A seeded waiting thread renders two path-access cards and one SSH-access card with three pending approvals",
          async ({ check }) => {
            const workspaces = await workspacesOf(page, projectId);
            const main = workspaces.find((row) => row.kind === "main");
            check(main, "e2e-repo must expose its main workspace.");
            seedApprovalThread(ctx.sandbox.home, {
              projectId,
              workspaceId: main.workspace_id,
              threadId: SEED_THREAD_ID,
              orderPath: canonicalOrder,
              deniedPath: canonicalDenied,
            });
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${SEED_THREAD_ID}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await card.click();
            const pathHeadings = page.getByText(
              "Outside workspace path access",
              { exact: true },
            );
            await pathHeadings.first().waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await pathHeadings.nth(1).waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            await page
              .getByText("SSH agent access", { exact: true })
              .first()
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await pathHeadings.count()) === 2,
              `The seeded turn must render two path-access cards, saw ${await pathHeadings.count()}.`,
            );
            check(
              (await page
                .getByText("SSH agent access", { exact: true })
                .count()) === 1,
              "The seeded turn must render one SSH-access card.",
            );
            orderCard = pathApprovalCard(page, canonicalOrder);
            deniedCard = pathApprovalCard(page, canonicalDenied);
            sshCard = sshApprovalCard(page);
            check(
              (await orderCard.count()) === 1,
              "The order.proto path card must be locatable.",
            );
            check(
              (await deniedCard.count()) === 1,
              "The denied.txt path card must be locatable.",
            );
            check(
              (await sshCard.count()) === 1,
              "The SSH approval card must be locatable.",
            );
            await waitForPendingCount(page, SEED_THREAD_ID, 3);
            check(
              (await pendingApprovals(page, SEED_THREAD_ID)) === 3,
              "The seeded thread must report three pending approvals.",
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C04-S02",
          "Graded path controls render and the two-step read/write confirmation grants the parent directory",
          async ({ check }) => {
            await orderCard
              .getByText(canonicalOrder, { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            for (const name of [
              "Allow directory (read-only)",
              "Allow this file (read-only)",
              "Allow read/write",
              "Deny",
            ]) {
              check(
                (await orderCard
                  .getByRole("button", { name, exact: true })
                  .count()) === 1,
                `The path card must offer "${name}".`,
              );
            }
            const sshText = (await sshCard.textContent()) ?? "";
            check(
              sshText.includes(
                "Local private keys become readable to this session; existing ControlMaster sockets stay blocked.",
              ),
              `The SSH card must name the private-key boundary: ${sshText}`,
            );
            check(
              (await sshCard
                .getByRole("button", {
                  name: "Allow SSH agent for this session",
                  exact: true,
                })
                .count()) === 1,
              "The SSH card must offer Allow SSH agent for this session.",
            );
            check(
              (await sshCard
                .getByRole("button", { name: "Deny", exact: true })
                .count()) === 1,
              "The SSH card must offer Deny.",
            );

            await orderCard
              .getByRole("button", { name: "Allow read/write", exact: true })
              .click();
            await orderCard
              .getByRole("button", {
                name: "Confirm read/write",
                exact: true,
              })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await pendingApprovals(page, SEED_THREAD_ID)) === 3,
              "The first read/write click must not resolve the approval.",
            );
            await orderCard
              .getByRole("button", {
                name: "Confirm read/write",
                exact: true,
              })
              .click();
            await waitForPendingCount(page, SEED_THREAD_ID, 2);
            await orderCard
              .getByText("Approved", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await orderCard
                .getByRole("button", {
                  name: "Allow directory (read-only)",
                  exact: true,
                })
                .isDisabled(),
              "A resolved path approval must disable its decision controls.",
            );
            const scope = await waitForScope(
              page,
              SEED_THREAD_ID,
              (candidate) =>
                candidate.grants.length === 1 &&
                candidate.grants[0].canonical_path === canonicalDir &&
                candidate.grants[0].access_mode === "read_write",
              "the approval-card read_write directory grant",
            );
            const grant = scope.grants[0];
            check(
              grant.is_directory === true,
              "Allow read/write must grant the parent directory.",
            );
            check(
              grant.scope === "session",
              `The approval grant must be session-scoped, saw ${grant.scope}.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C04-S03",
          "Denying the second path approval drops the pending count without adding a grant",
          async ({ check }) => {
            await deniedCard
              .getByRole("button", { name: "Deny", exact: true })
              .click();
            await waitForPendingCount(page, SEED_THREAD_ID, 1);
            await deniedCard
              .getByText("Denied", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await deniedCard
                .getByRole("button", { name: "Deny", exact: true })
                .isDisabled(),
              "A denied approval must disable its decision controls.",
            );
            const scope = await currentAccessScope(page, SEED_THREAD_ID);
            check(
              scope.grants.length === 1 &&
                !scope.grants.some(
                  (grant) => grant.canonical_path === canonicalDenied,
                ),
              `Denying the path must not add a grant: ${JSON.stringify(scope.grants)}`,
            );
          },
          { page },
        );

        await ctx.step(
          "S14-C04-S04",
          "Approving SSH access resolves the last approval, persists the capability and disables the card",
          async ({ check }) => {
            await sshCard
              .getByRole("button", {
                name: "Allow SSH agent for this session",
                exact: true,
              })
              .click();
            await waitForPendingCount(page, SEED_THREAD_ID, 0);
            await sshCard
              .getByText("Approved", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await sshCard
                .getByRole("button", {
                  name: "Allow SSH agent for this session",
                  exact: true,
                })
                .isDisabled(),
              "A resolved SSH approval must disable its decision controls.",
            );
            const scope = await waitForScope(
              page,
              SEED_THREAD_ID,
              (candidate) => candidate.ssh_agent_access === true,
              "ssh_agent_access on the seeded thread",
            );
            check(
              scope.ssh_agent_access === true,
              "Approving SSH access must persist the capability.",
            );
            check(
              (await pendingApprovals(page, SEED_THREAD_ID)) === 0,
              "No pending approval may remain after the SSH decision.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
