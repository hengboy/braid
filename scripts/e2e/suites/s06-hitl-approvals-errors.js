// Suite S06 — human-in-the-loop approvals, questions and failed-turn surfaces.
//
// Real fake-provider turns cover the tool approval, the two-step question panel,
// the `item/permissions/requestApproval` card and the `auth_error` failure. The
// timeline `TurnErrorCard` and the sidebar error dot need a failure code the
// shims cannot produce: every failure a shim reports is `auth_required`, which
// the workbench deliberately routes to the sign-in card instead of the error
// card (`shouldShowTurnError`). That one row is therefore seeded through the
// host's own SQLite schema by `seedFailedThread`, which fails loudly when the
// `sqlite3` client is not installed.

import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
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
  rawRpc,
  selectCodexModel,
  selectProject,
  submitViaForm,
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

/**
 * Pending approvals of one thread, read from a fresh `thread_subscribe`
 * snapshot: the host has no REST projection for approvals, so the raw RPC
 * snapshot is the authoritative count the UI itself renders from.
 */
async function pendingApprovals(page, threadId) {
  const snapshot = await rawRpc(page, "thread_subscribe", {
    thread_id: threadId,
    last_seq: 0,
  });
  const rows = Array.isArray(snapshot?.approvals) ? snapshot.approvals : [];
  return rows.filter((approval) => approval.status === "pending").length;
}

/** Opens the draft composer of one project and selects the fake Codex model. */
async function openCodexDraft(page, projectId) {
  await selectProject(page, "e2e-repo");
  const known = new Set(
    (await projectThreads(page, projectId)).map((row) => row.thread_id),
  );
  await createThreadThroughUi(page);
  await selectCodexModel(page);
  return known;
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
 * Seeds one failed thread with a single failed turn. `error_code` is a provider
 * failure (never `auth_required`), which is exactly what the shims cannot emit.
 */
function seedFailedThread(
  home,
  { projectId, workspaceId, threadId, title, reason },
) {
  const now = Date.now();
  const sql = `
PRAGMA busy_timeout = 10000;
BEGIN IMMEDIATE;
DELETE FROM proj_approvals WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_turns WHERE thread_id = '${sqlText(threadId)}';
DELETE FROM proj_threads WHERE thread_id = '${sqlText(threadId)}';
INSERT INTO proj_threads
  (thread_id, project_id, workspace_id, title, status, provider, provider_session_id,
   model, reasoning_effort, permission_mode, interaction_mode, queue_held,
   last_event_seq, updated_at, archived_at, forked_from_thread_id)
  VALUES ('${sqlText(threadId)}', '${sqlText(projectId)}', '${sqlText(workspaceId)}',
    '${sqlText(title)}', 'error', 'codex', NULL, 'gpt-6-luna', 'medium', 'supervised',
    'normal', 0, 0, ${now}, NULL, NULL);
INSERT INTO proj_turns
  (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort,
   user_message_json, created_at, started_at, finished_at, error_code,
   error_message, assistant_message, tool_calls_json)
  VALUES ('${sqlText(`${threadId}-turn-1`)}', '${sqlText(threadId)}', 1, 'failed',
    'codex', 'gpt-6-luna', 'medium',
    '{"text":"the failing request","attachments":[]}', ${now}, ${now}, ${now},
    'provider_error', '${sqlText(reason)}', NULL, '[]');
COMMIT;
`;
  runSeedSql(home, sql);
}

export default defineSuite({
  id: "S06",
  title: "HITL approvals and errors",
  feature: "src/features/thread",
  cases: [
    defineCase({
      id: "S06-C01",
      title: "Tool approval blocks the turn until it is approved",
      tags: ["core", "hitl"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let threadId = "";
        let helloBefore = 0;

        await ctx.step(
          "S06-C01-S01",
          "A supervised turn raises the inline approval card",
          async ({ check }) => {
            const known = await openCodexDraft(page, projectId);
            helloBefore = await helloCount(page);
            ctx.sandbox.providers.setCodexMode("approval");
            await submitViaForm(
              page,
              "run the command that needs approval, then say hello",
            );
            await page
              .getByText("Approval required", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await page
                .getByText("Tool: exec_command", { exact: true })
                .count()) === 1,
              "The approval card must name the requested tool.",
            );
            check(
              (await page
                .getByRole("button", { name: "Approve", exact: true })
                .count()) === 1,
              "The pending card must offer Approve.",
            );
            threadId = (await waitForNewThread(page, projectId, known))
              .thread_id;
            check(
              (await pendingApprovals(page, threadId)) === 1,
              "The host must report exactly one pending approval.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C01-S02",
          "Approving releases the turn to completion",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Approve", exact: true })
              .click();
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            check(
              (await page
                .getByText("hello from fake", { exact: true })
                .count()) >= 1,
              "The approved turn must finish with the deterministic reply.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C01-S03",
          "The resolved card leaves the pending state",
          async ({ check }) => {
            // A resolved approval stays rendered for its turn, so the observable
            // outcome is the resolved status plus a disabled decision pair, not
            // an unmounted card.
            await page
              .getByText("Approved", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await page
                .getByRole("button", { name: "Approve", exact: true })
                .isDisabled(),
              "A resolved approval must not accept a second decision.",
            );
            check(
              (await pendingApprovals(page, threadId)) === 0,
              "The raw pending approval count must return to zero.",
            );
            ctx.sandbox.providers.setCodexMode("fast");
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S06-C02",
      title: "Structured question is answered one step at a time",
      tags: ["core", "hitl"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const panel = page.locator(
          'section[aria-label="Question from the agent"]',
        );
        let threadId = "";
        let helloBefore = 0;

        await ctx.step(
          "S06-C02-S01",
          "The sticky question panel asks the first of two questions",
          async ({ check }) => {
            const known = await openCodexDraft(page, projectId);
            helloBefore = await helloCount(page);
            ctx.sandbox.providers.setCodexMode("question");
            await submitViaForm(page, "ask me the two questions");
            await panel.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const text = (await panel.textContent()) ?? "";
            check(
              text.includes("The agent has a question"),
              "The panel must announce the agent's question.",
            );
            check(
              text.includes("Which scope should this use?"),
              `The first question is missing: ${text}`,
            );
            check(
              text.includes("Question 1 of 2"),
              "A two-question payload must show its step counter.",
            );
            check(
              (await panel
                .getByRole("button", { name: "Both", exact: true })
                .count()) === 1,
              "The offered option must render as a choice row.",
            );
            threadId = (await waitForNewThread(page, projectId, known))
              .thread_id;
          },
          { page },
        );

        await ctx.step(
          "S06-C02-S02",
          "Choosing an option advances to the custom-answer step",
          async ({ check }) => {
            await panel
              .getByRole("button", { name: "Both", exact: true })
              .click();
            const next = panel.getByRole("button", {
              name: "Next",
              exact: true,
            });
            check(
              await next.isEnabled(),
              "Next must be enabled once an option is picked.",
            );
            await next.click();
            const answer = page.getByRole("textbox", {
              name: "What should it be called?",
            });
            await answer.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await answer.fill("release candidate");
            check(
              (await panel
                .getByRole("button", { name: "Back", exact: true })
                .count()) === 1,
              "The second step must offer Back.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C02-S03",
          "Submitting the answers commits the answered timeline row",
          async ({ check }) => {
            await panel
              .getByRole("button", { name: "Submit", exact: true })
              .click();
            await panel.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            const answered = page.locator("[data-question-reply]");
            await answered.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const text = (await answered.first().textContent()) ?? "";
            check(
              text.includes("Which scope should this use?"),
              `The answered row must keep the question: ${text}`,
            );
            check(
              text.includes("release candidate"),
              `The answered row must carry the typed answer: ${text}`,
            );
            await waitHello(page, helloBefore + 1);
            check(
              (await pendingApprovals(page, threadId)) === 0,
              "An answered question must leave no pending approval behind.",
            );
            ctx.sandbox.providers.setCodexMode("fast");
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S06-C03",
      title: "Permissions request and MCP elicitation are both answerable",
      tags: ["core", "hitl"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const panel = page.locator(
          'section[aria-label="Question from the agent"]',
        );
        let helloBefore = 0;

        await ctx.step(
          "S06-C03-S01",
          "The permissions request renders the shared approval card",
          async ({ check }) => {
            await openCodexDraft(page, projectId);
            helloBefore = await helloCount(page);
            // `item/permissions/requestApproval` is normalized to a tool approval,
            // so the workbench renders the same ApprovalCard as a command request.
            ctx.sandbox.providers.setCodexMode("permissions");
            await submitViaForm(page, "ask for the release permissions");
            await page
              .getByText("Approval required", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await page
                .getByText("Tool: request_permissions", { exact: true })
                .count()) === 1,
              "The card must name the permissions request.",
            );
            check(
              (await page.locator("pre", { hasText: "network" }).count()) >= 1,
              "The card must serialize the requested permission payload.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C03-S02",
          "Approving the permissions request completes the turn",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Approve", exact: true })
              .click();
            await waitHello(page, helloBefore + 1);
            await waitForThreadIdle(page);
            check(
              (await page
                .getByText("hello from fake", { exact: true })
                .count()) >= 1,
              "The granted turn must finish with the deterministic reply.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C03-S03",
          "A form-mode elicitation renders as a two-step question panel",
          async ({ check }) => {
            // A renderable form elicitation becomes an ordinary question, so it
            // reuses the sticky panel with the provider's own field titles.
            ctx.sandbox.providers.setCodexMode("elicitation");
            await submitViaForm(page, "ask the release form");
            await panel.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const text = (await panel.textContent()) ?? "";
            check(
              text.includes("Targets"),
              `The elicitation schema title must render: ${text}`,
            );
            check(
              text.includes("Question 1 of 2"),
              "The elicitation must ask one schema field at a time.",
            );
            await panel
              .getByRole("button", { name: "staging", exact: true })
              .click();
            await panel
              .getByRole("button", { name: "Next", exact: true })
              .click();
            const confirm = page.getByRole("textbox", {
              name: "Confirm the release",
            });
            await confirm.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await confirm.fill("yes");
            await panel
              .getByRole("button", { name: "Submit", exact: true })
              .click();
            await panel.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            await waitHello(page, helloBefore + 2);
            await page
              .locator("[data-question-reply]")
              .first()
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await page.locator("[data-question-reply]").count()) >= 1,
              "The answered elicitation must leave an answered row.",
            );
            ctx.sandbox.providers.setCodexMode("fast");
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S06-C04",
      title:
        "Failed turns surface on the card, the sidebar and the review pane",
      tags: ["core", "errors"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        const seeded = { threadId: "thread-s06-error" };
        const reason = "provider stream ended unexpectedly";
        let helloBefore = 0;

        await ctx.step(
          "S06-C04-S01",
          "An auth failure shows the provider sign-in card",
          async ({ check }) => {
            const known = await openCodexDraft(page, projectId);
            helloBefore = await helloCount(page);
            ctx.sandbox.providers.setCodexMode("auth_error");
            await submitViaForm(page, "a turn that loses its credentials");
            await page
              .getByText("Provider sign-in required", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await page
              .getByText(
                "Sign in to codex on the host, then retry the message.",
                { exact: true },
              )
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const threadId = (await waitForNewThread(page, projectId, known))
              .thread_id;
            // `auth_required` keeps the inert status dot: the sign-in card owns
            // the failure, so the error peek must stay unavailable.
            check(
              (await page
                .locator(
                  `[data-thread-card][data-thread-id="${threadId}"] [data-testid="thread-error-dot"]`,
                )
                .count()) === 0,
              "An auth-required thread must not offer the error peek.",
            );
            ctx.sandbox.providers.setCodexMode("fast");
          },
          { page },
        );

        await ctx.step(
          "S06-C04-S02",
          "A rejected review command surfaces a dismissible alert",
          async ({ check }) => {
            await openReview(page, "diff");
            await page
              .getByRole("button", { name: "Undo", exact: true })
              .click();
            const alert = page
              .locator('div[role="alert"]', { hasText: "Dismiss" })
              .first();
            await alert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await alert.textContent()) ?? "").includes(
                "no rollback to undo",
              ),
              "The rejected undo must explain itself in the alert.",
            );
            for (let attempt = 0; attempt < 3; attempt += 1) {
              const dismiss = page.getByRole("button", {
                name: "Dismiss",
                exact: true,
              });
              if ((await dismiss.count()) === 0) break;
              await dismiss.last().click({ force: true });
              await page.waitForTimeout(150);
            }
            await alert.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
            await closeReview(page);
          },
          { page },
        );

        await ctx.step(
          "S06-C04-S03",
          "A seeded failed turn renders the timeline error card",
          async ({ check }) => {
            const workspaces = await workspacesOf(page, projectId);
            const main = workspaces.find((row) => row.kind === "main");
            check(main, "e2e-repo must expose its main workspace.");
            seedFailedThread(ctx.sandbox.home, {
              projectId,
              workspaceId: main.workspace_id,
              threadId: seeded.threadId,
              title: "Seeded provider failure",
              reason,
            });
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${seeded.threadId}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.click();
            const errorCard = page.locator('[data-testid="turn-error-card"]');
            await errorCard.waitFor({
              state: "visible",
              timeout: LONG_TIMEOUT,
            });
            check(
              (await page.getByTestId("turn-error-reason").textContent()) ===
                reason,
              "The collapsed card must show the persisted reason.",
            );
            check(
              (await page
                .getByRole("button", { name: "Show details", exact: true })
                .count()) === 1,
              "The error card must offer its detail disclosure.",
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C04-S04",
          "Expanded details and the copied reason match the record",
          async ({ check }) => {
            await page
              .getByRole("button", { name: "Show details", exact: true })
              .click();
            const details = page.locator('[data-testid="turn-error-details"]');
            await details.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const text = (await details.textContent()) ?? "";
            check(
              text.includes("provider_error"),
              `The details must name the persisted error code: ${text}`,
            );
            check(
              text.includes(reason),
              "The details must carry the raw provider message.",
            );
            await page
              .context()
              .grantPermissions(["clipboard-read", "clipboard-write"]);
            await page
              .getByRole("button", { name: "Copy reason", exact: true })
              .first()
              .click();
            const copied = await page.evaluate(() =>
              navigator.clipboard.readText(),
            );
            check(
              copied === reason,
              `Copy reason wrote "${copied}" instead of the reason.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S06-C04-S05",
          "The sidebar dot opens the failure peek for that thread",
          async ({ check }) => {
            const row = page.locator(
              `[data-thread-card][data-thread-id="${seeded.threadId}"]`,
            );
            const dot = row.locator('[data-testid="thread-error-dot"]');
            await dot.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await dot.getAttribute("aria-expanded")) === "false",
              "The error dot must start collapsed.",
            );
            await dot.click();
            const peek = page.locator('[data-testid="thread-error-peek"]');
            await peek.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByTestId("thread-error-peek-reason")
                .textContent()) === reason,
              "The peek must show the one-line failure reason.",
            );
            check(
              (
                (await page
                  .getByTestId("thread-error-peek-meta")
                  .textContent()) ?? ""
              ).includes("Turn 1"),
              "The peek must name the failed turn ordinal.",
            );
            await peek.getByRole("button", { name: "Open thread" }).click();
            await peek.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S06-C04-S06",
          "Retrying the failed turn records a fresh completed turn",
          async ({ check }) => {
            helloBefore = await helloCount(page);
            await page
              .getByRole("button", { name: "Retry", exact: true })
              .click();
            await waitHello(page, helloBefore + 1);
            check(
              (await page
                .locator('[data-testid="turn-error-card"]')
                .count()) === 1,
              "Retry must leave the failed record untouched.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
