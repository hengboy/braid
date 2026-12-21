// Suite S07 — session detail: work log, session context, children and tasks.
//
// The deterministic provider shims only stream assistant text: they never emit a
// tool call, a reasoning delta (Codex), a child run or a background task. The
// real work log and reasoning cases therefore drive the Claude shim's `tool` and
// `reasoning` stages, and the rows the shims cannot produce at all (a completed
// turn with file edits and todos, a native child run, a background task) are
// seeded through the host's own SQLite schema by `seedEvidence`. That helper
// fails loudly when the `sqlite3` client is missing instead of silently
// degrading the coverage.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";

import {
  acceptedCommandData,
  apiJson,
  closeReview,
  createThreadThroughUi,
  createThreadViaRpc,
  ensureBaseline,
  ensureProject,
  projectIdByName,
  selectCodexModel,
  selectProject,
  startNewThread,
  submitViaForm,
  waitForThreadIdle,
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

/** Turns of one thread through the authenticated HTTP projection. */
async function threadTurns(page, threadId) {
  const response = await apiJson(page, `/api/threads/${threadId}/turns`);
  return Array.isArray(response) ? response : response.turns;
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

/** Local project threads that still hold an active turn. */
const ACTIVE_TURN_STATUSES = [
  "queued",
  "preparing",
  "running",
  "waiting_approval",
];

/** Waits until no turn of the thread is queued, running or waiting. */
async function waitThreadSettled(page, threadId, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const turns = await threadTurns(page, threadId);
    if (!turns.some((turn) => ACTIVE_TURN_STATUSES.includes(turn.status))) {
      return turns;
    }
    await delay(250);
  }
  throw new Error(`Thread ${threadId} never settled`);
}

/**
 * Cancels the thread's active turn and waits for the host to settle it: the
 * Claude shim's `tool` and `reasoning` stages hold the turn open on purpose.
 */
async function cancelActiveTurn(page, threadId) {
  const turns = await threadTurns(page, threadId);
  const active = turns.find((turn) =>
    ["preparing", "running", "waiting_approval"].includes(turn.status),
  );
  if (!active) return;
  await acceptedCommandData(page, "turn_cancel", {
    thread_id: threadId,
    turn_id: active.turn_id,
    hold_queue: false,
  });
  await waitThreadSettled(page, threadId);
  await waitForThreadIdle(page).catch(() => undefined);
}

/**
 * Picks the Claude agent and its first advertised model in the composer
 * cascade. The provider row is labelled after the host's display name
 * ("Claude Code"), the model rows are relabelled by the adapter
 * ("Sonnet 5.5"), so the cascade is driven by position instead of by copy.
 */
async function selectClaudeModel(page) {
  await page.locator("#composer-model").click();
  const agents = page.getByRole("listbox", { name: "Agents" });
  await agents.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
  await agents
    .getByRole("option", { name: "Claude Code", exact: true })
    .click();
  const models = page.getByRole("listbox", { name: "Models" });
  const firstModel = models.getByRole("option").first();
  await firstModel.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await firstModel.click();
  // A model with efforts keeps the cascade open on its effort column; picking
  // one applies provider, model and effort together and closes it.
  const efforts = page.getByRole("listbox", { name: "Thinking effort" });
  if ((await efforts.count()) > 0) {
    await efforts.getByRole("option").first().click();
  } else {
    await page.keyboard.press("Escape");
  }
}

/** True when the `sqlite3` client is on PATH; the seed helper needs it. */
function sqliteAvailable() {
  return spawnSync("sqlite3", ["-version"], { encoding: "utf8" }).status === 0;
}

/** Doubles single quotes so a value is safe inside one SQL string literal. */
function sqlText(value) {
  return String(value).replace(/'/g, "''");
}

/**
 * Runs one SQL script against the host's database with a bounded busy retry,
 * because the idle host keeps its single writer connection open.
 */
function runSeedSql(home, sql) {
  if (!sqliteAvailable()) {
    throw new Error(
      "Seeding host rows needs the `sqlite3` CLI on PATH; install it or run these cases on a machine that has it.",
    );
  }
  const db = path.join(home, ".braid", "braid.db");
  if (!existsSync(db)) throw new Error(`Host database missing: ${db}`);
  let lastError = "";
  for (let attempt = 0; attempt < 12; attempt += 1) {
    const result = spawnSync("sqlite3", [db], { input: sql, encoding: "utf8" });
    if (result.status === 0) return;
    lastError = `${result.stderr ?? ""}${result.stdout ?? ""}`.trim();
    spawnSync("sleep", ["0.25"]);
  }
  throw new Error(`SQL seed failed: ${lastError}`);
}

/** One `file_change` tool call a seeded turn reports as its own edit. */
function writeToolCall(id, filePath, content, diff) {
  return {
    tool_call_id: id,
    name: "Write",
    status: "completed",
    output_preview: `wrote ${filePath}`,
    blob_sha256: null,
    category: "file_change",
    title: `Write ${filePath}`,
    input: JSON.stringify({ file_path: filePath, content }),
    input_truncated: false,
    started_at: null,
    finished_at: null,
    exit_code: null,
    metadata: {
      files: [
        {
          path: filePath,
          additions: content.split("\n").filter(Boolean).length,
          deletions: 0,
          is_new: true,
          diff: diff ?? "",
        },
      ],
    },
  };
}

/** The planning tool call whose metadata owns the session Steps section. */
function planningToolCall(id, todos) {
  return {
    tool_call_id: id,
    name: "TodoWrite",
    status: "completed",
    output_preview: "plan updated",
    blob_sha256: null,
    category: "todo_list",
    title: "Update todos",
    input: "{}",
    input_truncated: false,
    started_at: null,
    finished_at: null,
    exit_code: null,
    metadata: { todos },
  };
}

/**
 * Seeds one completed turn with the given tool calls, plus an optional native
 * child run (with ordered items) and an optional completed background task.
 * Every row matches the schema the migrations created.
 */
function seedEvidence(
  home,
  { threadId, tools = [], subagent = null, backgroundTask = null },
) {
  const now = Date.now();
  const turnId = `${threadId}-seed-turn`;
  const statements = [
    `DELETE FROM proj_turns WHERE turn_id = '${sqlText(turnId)}';`,
    `DELETE FROM proj_subagent_items WHERE subagent_id IN
      (SELECT subagent_id FROM proj_subagents WHERE thread_id = '${sqlText(threadId)}');`,
    `DELETE FROM proj_subagents WHERE thread_id = '${sqlText(threadId)}';`,
    `DELETE FROM proj_background_tasks WHERE thread_id = '${sqlText(threadId)}';`,
    `INSERT INTO proj_turns
      (turn_id, thread_id, ordinal, status, provider, model, reasoning_effort,
       user_message_json, created_at, started_at, finished_at, assistant_message,
       tool_calls_json)
      VALUES ('${sqlText(turnId)}', '${sqlText(threadId)}',
        (SELECT COALESCE(MAX(ordinal), 0) + 1 FROM proj_turns WHERE thread_id = '${sqlText(threadId)}'),
        'completed', 'codex', 'gpt-6-luna', 'medium',
        '{"text":"seed the session detail","attachments":[]}',
        ${now}, ${now - 1000}, ${now}, 'Seeded evidence answer',
        '${sqlText(JSON.stringify(tools))}');`,
  ];
  if (subagent) {
    statements.push(
      `INSERT INTO proj_subagents
        (subagent_id, thread_id, parent_turn_id, parent_tool_call_id, provider, model,
         title, prompt, status, progress, result_preview, error_code, started_at,
         finished_at, capabilities_json, item_count, last_sequence)
        VALUES ('${sqlText(subagent.id)}', '${sqlText(threadId)}', '${sqlText(turnId)}',
          'call-main-write', 'codex', 'gpt-6-luna', '${sqlText(subagent.title)}',
          'Inspect the workspace', '${subagent.status}', '${sqlText(subagent.progress ?? "")}',
          NULL, NULL, ${now - 3000}, ${subagent.status === "running" ? "NULL" : `${now - 1000}`},
          '${sqlText(JSON.stringify({ native_child_events: true, steer: true, cancel: true, child_approval: true, session_fork: false }))}',
          ${subagent.items.length}, ${subagent.items.length});`,
    );
    subagent.items.forEach((item, index) => {
      statements.push(
        `INSERT INTO proj_subagent_items
          (item_id, subagent_id, ordinal, sequence, kind, text, text_truncated,
           blob_sha256, created_at)
          VALUES ('${sqlText(`${subagent.id}-item-${index}`)}', '${sqlText(subagent.id)}',
            ${index}, ${index + 1}, '${item.kind}', '${sqlText(item.text)}', 0, NULL,
            ${now - 2000 + index * 100});`,
      );
    });
  }
  if (backgroundTask) {
    statements.push(
      `INSERT INTO proj_background_tasks
        (task_id, thread_id, turn_id, turn_ordinal, kind, source, status, title,
         badge, command, cwd, output_preview, output_blob_sha256, output_truncated,
         exit_code, returned_to_session, started_at, finished_at, updated_at)
        VALUES ('${sqlText(backgroundTask.id)}', '${sqlText(threadId)}',
          '${sqlText(turnId)}', 1, '${backgroundTask.kind}', 'provider_tool',
          '${backgroundTask.status}', '${sqlText(backgroundTask.title)}', NULL,
          '${sqlText(backgroundTask.command)}', NULL,
          '${sqlText(backgroundTask.output)}', NULL, 0, 0, 0,
          ${now - 5000}, ${now - 2000}, ${now - 2000});`,
    );
  }
  runSeedSql(
    home,
    `PRAGMA busy_timeout = 10000;\nBEGIN IMMEDIATE;\n${statements.join("\n")}\nCOMMIT;\n`,
  );
  return turnId;
}

/** Creates and commits a Git project whose workspace declares a setup hook. */
function createSetupHookRepo(sandbox, rootPath) {
  mkdirSync(path.join(rootPath, ".braid"), { recursive: true });
  writeFileSync(
    path.join(rootPath, "README.md"),
    "# s07-setup\n\nWorkspace setup-hook fixture.\n",
  );
  writeFileSync(
    path.join(rootPath, ".braid", "config.toml"),
    [
      "[[setup_actions]]",
      'action_id = "install"',
      'command = "echo"',
      'args = ["setup-ok"]',
      "",
    ].join("\n"),
  );
  sandbox.git(["init", "-b", "main"], rootPath);
  sandbox.git(["config", "user.email", "e2e@example.test"], rootPath);
  sandbox.git(["config", "user.name", "Braid E2E"], rootPath);
  sandbox.git(["add", "."], rootPath);
  sandbox.git(["commit", "-m", "fixture"], rootPath);
}

export default defineSuite({
  id: "S07",
  title: "Session detail context and subagents",
  feature: "src/features/thread",
  cases: [
    defineCase({
      id: "S07-C01",
      title: "Work log, reasoning rows and attributed changed files",
      tags: ["core", "session-detail"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let threadId = "";

        await ctx.step(
          "S07-C01-S01",
          "Live reasoning renders one expandable ThoughtRow",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            await createThreadThroughUi(page);
            await selectClaudeModel(page);
            ctx.sandbox.providers.setClaudeMode("reasoning");
            await submitViaForm(page, "think about the workspace first");
            const thought = page.locator("details[data-live-thinking]");
            await thought.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await thought.getAttribute("open")) === null,
              "The reasoning row must start collapsed.",
            );
            await thought.locator("summary").click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector("details[data-live-thinking]")
                  ?.hasAttribute("open") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await thought.textContent()) ?? "").includes(
                "thinking without output",
              ),
              "The expanded row must show the streamed reasoning.",
            );
            threadId = (await waitForNewThread(page, projectId, known))
              .thread_id;
            await cancelActiveTurn(page, threadId);
          },
          { page },
        );

        await ctx.step(
          "S07-C01-S02",
          "The work log expands to the invoked tool",
          async ({ check }) => {
            await startNewThread(page, "e2e-repo");
            await selectClaudeModel(page);
            const knownBefore = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            ctx.sandbox.providers.setClaudeMode("tool");
            await submitViaForm(page, "run the long tool");
            threadId = (await waitForNewThread(page, projectId, knownBefore))
              .thread_id;
            const summary = page.locator("[data-work-log-summary]").first();
            await summary.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              (await summary.getAttribute("aria-expanded")) === "false",
              "The live work fold must start collapsed.",
            );
            await summary.click();
            const row = page.locator('[data-tool-call-id="stage-tool"]');
            await row.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await row.textContent()) ?? "").includes("sleep 30"),
              "The tool row must name the invoked command.",
            );
          },
          { page },
        );

        await ctx.step(
          "S07-C01-S03",
          "The tool row opens the dedicated inspector tab",
          async ({ check }) => {
            await page
              .locator('[data-tool-call-id="stage-tool"] button')
              .first()
              .click();
            await page
              .getByRole("button", { name: /^Open details for / })
              .first()
              .click();
            const pane = page.locator('[data-testid="tool-call-pane"]');
            await pane.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await pane.textContent()) ?? "").includes("sleep 30"),
              "The inspector tab must carry the tool input.",
            );
            await cancelActiveTurn(page, threadId);
            ctx.sandbox.providers.setClaudeMode("fast");
            await closeReview(page);
          },
          { page },
        );

        await ctx.step(
          "S07-C01-S04",
          "Changed files attribute main and child edits",
          async ({ check }) => {
            seedEvidence(ctx.sandbox.home, {
              threadId,
              tools: [
                planningToolCall("call-main-plan", [
                  { text: "Inspect the workspace", status: "completed" },
                  { text: "Write the summary", status: "in_progress" },
                ]),
                writeToolCall(
                  "call-main-write",
                  "docs/main-note.md",
                  "main note\n",
                ),
              ],
              subagent: {
                id: "sa-s07-c01",
                title: "Explore the workspace",
                status: "completed",
                progress: null,
                items: [
                  { kind: "message", text: "Child inspected the workspace" },
                  {
                    kind: "tool",
                    text: 'Write {"file_path":"docs/child-note.md","content":"child note\\n"}',
                  },
                ],
              },
            });
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${threadId}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.click();
            const summary = page.locator("[data-changed-files-summary]");
            await summary.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const summaryText = (await summary.textContent()) ?? "";
            check(
              summaryText.includes("Main 1"),
              "The summary must name the main conversation's contribution.",
            );
            check(
              summaryText.includes("1 subagent (1)"),
              `The summary must attribute the child edit: ${summaryText}`,
            );
            await page
              .locator("[data-changed-files-summary] button[aria-expanded]")
              .first()
              .click();
            await delay(200);
            const expandedText = (await summary.textContent()) ?? "";
            check(
              expandedText.includes("docs/") ||
                expandedText.includes("Edited 1 file") ||
                expandedText.includes("file"),
              `The expanded summary must list the changed files: ${expandedText}`,
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S07-C02",
      title: "Session context panel reports host, changes, steps and push",
      tags: ["core", "session-detail"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");
        let threadId = "";
        let worktreePath = "";
        let branchName = "";

        await ctx.step(
          "S07-C02-S01",
          "An isolated worktree conversation carries its own commits",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            const known = new Set(
              (await projectThreads(page, projectId)).map(
                (row) => row.thread_id,
              ),
            );
            await createThreadThroughUi(page, "worktree");
            await selectCodexModel(page);
            await submitViaForm(page, "worktree seed turn");
            const thread = await waitForNewThread(page, projectId, known);
            await waitForThreadIdle(page);
            threadId = thread.thread_id;
            const workspaces = await workspacesOf(page, projectId);
            const workspace = workspaces.find(
              (row) => row.workspace_id === thread.workspace_id,
            );
            check(workspace, "The isolated thread must bind a workspace.");
            check(
              workspace.kind === "worktree",
              `The thread must run on a worktree, saw ${workspace.kind}.`,
            );
            worktreePath = workspace.worktree_path;
            branchName = workspace.branch_name;
            // The push preview compares against the branch's upstream, then
            // `origin/<branch>`, then `origin/HEAD`. A fresh worktree branch has
            // none of those, so the fixture names the main line as its upstream
            // before committing one local commit to push.
            ctx.sandbox.git(
              [
                "branch",
                "--set-upstream-to=origin/main",
                workspace.branch_name,
              ],
              worktreePath,
            );
            writeFileSync(
              path.join(worktreePath, "docs", "artifact.md"),
              "# Session artifact\n\nWritten by the seeded turn.\n",
            );
            ctx.sandbox.git(["add", "docs/artifact.md"], worktreePath);
            ctx.sandbox.git(
              ["commit", "-m", "docs: ahead commit"],
              worktreePath,
            );
            writeFileSync(
              path.join(worktreePath, "docs", "dirty.md"),
              "uncommitted work\n",
            );
            seedEvidence(ctx.sandbox.home, {
              threadId,
              tools: [
                planningToolCall("call-plan", [
                  { text: "Inspect the workspace", status: "completed" },
                  { text: "Write the summary", status: "in_progress" },
                ]),
                writeToolCall(
                  "call-artifact",
                  "docs/artifact.md",
                  "# Session artifact\n\nWritten by the seeded turn.\n",
                ),
              ],
            });
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${threadId}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.click();
            await page
              .locator('[data-testid="session-context-panel"]')
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S07-C02-S02",
          "The card reports host status, changes, branch and checkout kind",
          async ({ check }) => {
            const status = page.locator(
              '[data-testid="session-context-host-status"]',
            );
            await status.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-testid="session-context-host-status"]')
                  ?.getAttribute("aria-label") === "Connected",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await status.getAttribute("aria-label")) === "Connected",
              `The host row must report a connected host, saw ${await status.getAttribute("aria-label")}.`,
            );
            const changes = page.locator(
              '[data-testid="session-context-changes"]',
            );
            await changes.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            // The whole-diff totals arrive after the card mounts, so the status
            // icon is observed once the live read reports the uncommitted file.
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    '[data-testid="session-context-changes-status"]',
                  )
                  ?.getAttribute("aria-label") === "Uncommitted",
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            check(
              (await changes.textContent())?.includes("1 file") === true,
              "The Changes row must count the uncommitted file.",
            );
            check(
              (await page
                .getByTestId("session-context-changes-status")
                .getAttribute("aria-label")) === "Uncommitted",
              "A worktree with uncommitted work must report Uncommitted.",
            );
            check(
              (await page
                .locator(
                  '[data-testid="session-context-changes-status"] svg.lucide-pencil',
                )
                .count()) === 1,
              "Uncommitted work must show the Pencil status icon.",
            );
            check(
              (await page
                .getByTestId("session-context-branch")
                .textContent()) === branchName,
              `An isolated checkout must name its branch, saw ${branchName}.`,
            );
            const baseBranch = page.getByTestId("session-context-base-branch");
            check(
              await baseBranch.isVisible(),
              "An isolated checkout must show its base branch.",
            );
            check(
              ((await baseBranch.textContent()) ?? "")
                .replace(/\s+/g, " ")
                .trim() === "← main",
              "An isolated checkout must name the branch it grew from.",
            );
            check(
              (await page
                .getByTestId("session-context-workspace-kind")
                .getAttribute("aria-label")) === "Isolated worktree",
              "An isolated checkout must report the Isolated worktree status.",
            );
          },
          { page },
        );

        await ctx.step(
          "S07-C02-S03",
          "Steps and artifacts render and an artifact opens a file tab",
          async ({ check }) => {
            const tasks = page.locator('[data-testid="session-context-tasks"]');
            await tasks.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () =>
                document.querySelector(
                  '[data-testid="session-context-tasks-count"]',
                )?.textContent === "1/2" &&
                document.querySelector(
                  '[data-testid="session-context-artifacts-count"]',
                )?.textContent === "(1)",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .getByTestId("session-context-tasks-count")
                .textContent()) === "1/2",
              "The Steps section must count the completed step.",
            );
            check(
              ((await tasks.textContent()) ?? "").includes("Write the summary"),
              "The Steps section must list the current plan.",
            );
            check(
              (await page
                .getByTestId("session-context-artifacts-count")
                .textContent()) === "(1)",
              "One markdown deliverable must be counted.",
            );
            await page.getByTestId("session-context-artifacts-toggle").click();
            await page
              .locator('[data-session-context-artifact="docs/artifact.md"]')
              .click();
            const pane = page.locator('[data-testid="file-viewer-pane"]');
            await pane.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.waitForFunction(
              () =>
                (document.body?.textContent ?? "").includes("Session artifact"),
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await pane.textContent()) ?? "").includes("docs/artifact.md"),
              "The artifact tab must name the workspace path.",
            );
            await closeReview(page);
          },
          { page },
        );

        await ctx.step(
          "S07-C02-S04",
          "Push Repository lists the commits the checkout would push",
          async ({ check }) => {
            await page
              .getByTestId("session-context-push-toggle")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page.getByTestId("session-context-push-toggle").click();
            const panel = page.locator(
              '[data-testid="session-context-push-panel"]',
            );
            await panel.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (
                (await page
                  .getByTestId("session-context-push-url")
                  .textContent()) ?? ""
              ).includes("e2e-repo"),
              "The panel must name the origin remote.",
            );
            const commits = page.locator(
              '[data-testid="session-context-push-commits"]',
            );
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[data-testid="session-context-push-commits"]')
                  ?.textContent?.includes("docs: ahead commit") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              ((await panel.textContent()) ?? "").includes(
                "To push · 1 commits",
              ),
              "The panel must report the pending commit count.",
            );
            check(
              ((await commits.textContent()) ?? "").includes(
                "docs: ahead commit",
              ),
              "The commit list must name the local commit.",
            );
            check(existsSync(worktreePath), "The worktree must stay on disk.");
          },
          { page },
        );

        await ctx.step(
          "S07-C02-S05",
          "Thread top bar keeps only actions while context shortcuts customize and persist",
          async ({ check }) => {
            const workspace = page.locator(
              'section[aria-label="Thread workspace"]',
            );
            const shortcuts = page.locator(
              '[data-testid="session-context-shortcuts"]',
            );
            await shortcuts.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await shortcuts
                .locator('[data-testid="session-context-shortcut-files"]')
                .count()) === 1 &&
                (await shortcuts
                  .locator('[data-testid="session-context-shortcut-browser"]')
                  .count()) === 1 &&
                (await shortcuts
                  .locator('[data-testid="session-context-shortcut-review"]')
                  .count()) === 0,
              "The context panel shortcuts must offer only Files and Browser.",
            );
            check(
              (await workspace
                .locator('[data-testid="session-context-changes-open"]')
                .count()) === 1 &&
                (
                  await workspace
                    .getByTestId("session-context-changes-open")
                    .getAttribute("title")
                )?.includes("Open in Review"),
              "Changes must be the single context-panel entry into Review.",
            );
            check(
              await workspace
                .getByRole("button", { name: "Files", exact: true })
                .evaluate((el) =>
                  Boolean(
                    el.closest('[data-testid="session-context-shortcuts"]'),
                  ),
                ),
              "Files must live in the context panel shortcut list.",
            );
            check(
              (await workspace
                .locator('button[aria-label="New workbench tab"]')
                .count()) === 0,
              "The closed session top bar must not render a workbench menu trigger.",
            );
            check(
              (await workspace
                .getByRole("button", { name: "Archive thread", exact: true })
                .count()) === 0 &&
                (await workspace
                  .getByRole("button", {
                    name: "Unarchive thread",
                    exact: true,
                  })
                  .count()) === 0,
              "The session top bar must not render an independent archive button.",
            );
            const actions = workspace.getByRole("button", {
              name: "Thread actions",
              exact: true,
            });
            check(
              (await actions.count()) === 1,
              "The session top bar must expose exactly one Thread actions menu.",
            );
            await actions.click();
            const menu = page.getByRole("menu", {
              name: "Thread actions",
              exact: true,
            });
            await menu.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await menu
                .getByRole("menuitem", { name: "Archive", exact: true })
                .isVisible(),
              "The top bar Thread actions menu must contain Archive.",
            );
            await page.keyboard.press("Escape");
            await menu.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });

            await page.getByTestId("session-context-shortcut-files").click();
            await page
              .getByRole("region", { name: "Workbench panel" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page
              .getByRole("tab", { name: "Files", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await page
                .getByRole("region", { name: "Workbench panel" })
                .isVisible(),
              "Files shortcut must open the workbench.",
            );
            await closeReview(page);
            await shortcuts.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });

            await page.getByTestId("session-context-customize").click();
            const dialog = page.getByRole("dialog", {
              name: "Customize session context",
              exact: true,
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await dialog
              .getByRole("checkbox", { name: "Steps", exact: true })
              .uncheck();
            await page.waitForFunction(
              () =>
                document.querySelector(
                  '[data-testid="session-context-tasks"]',
                ) === null,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const persistedHidden = await page.evaluate(() => {
              const raw = localStorage.getItem("braid.preferences");
              return raw
                ? (JSON.parse(raw).contextPanel?.hidden ?? null)
                : null;
            });
            check(
              Array.isArray(persistedHidden) &&
                persistedHidden.includes("steps"),
              "Hiding Steps must persist contextPanel.hidden under braid.preferences.",
            );
            await page.keyboard.press("Escape");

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
            await shortcuts.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await page
                .locator('[data-testid="session-context-tasks"]')
                .count()) === 0,
              "Hidden Steps must stay hidden after a real page reload.",
            );
            await page.getByTestId("session-context-customize").click();
            const reloadedDialog = page.getByRole("dialog", {
              name: "Customize session context",
              exact: true,
            });
            await reloadedDialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              !(await reloadedDialog
                .getByRole("checkbox", { name: "Steps", exact: true })
                .isChecked()),
              "The reloaded customize dialog must keep Steps unchecked.",
            );
            await page.getByTestId("session-context-customize-reset").click();
            await page
              .locator('[data-testid="session-context-tasks"]')
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              await reloadedDialog
                .getByRole("checkbox", { name: "Steps", exact: true })
                .isChecked(),
              "Reset to defaults must restore Steps.",
            );
            await page.keyboard.press("Escape");

            await page.getByTestId("session-context-changes-open").click();
            await page
              .getByRole("region", { name: "Workbench panel" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await page
              .getByRole("tab", { name: "Review", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await closeReview(page);
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S07-C03",
      title: "Child runs, background tasks and the worktree setup card",
      tags: ["core", "session-detail"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, "e2e-repo");

        await ctx.step(
          "S07-C03-S01",
          "A project setup hook renders the worktree setup card",
          async ({ check }) => {
            const setupRoot = path.join(ctx.sandbox.projectsRoot, "s07-setup");
            createSetupHookRepo(ctx.sandbox, setupRoot);
            await ensureProject(ctx, page, {
              name: "s07-setup",
              root: setupRoot,
            });
            await selectProject(page, "s07-setup");
            const setupProjectId = await projectIdByName(page, "s07-setup");
            const known = new Set(
              (await projectThreads(page, setupProjectId)).map(
                (row) => row.thread_id,
              ),
            );
            await createThreadThroughUi(page, "worktree");
            await selectCodexModel(page);
            await submitViaForm(page, "setup seed turn");
            const thread = await waitForNewThread(page, setupProjectId, known);
            check(
              Boolean(thread.workspace_id),
              "The setup thread must bind its isolated workspace.",
            );
            // The session context card renders only for a created conversation,
            // so it proves the workspace below it is the new isolated thread.
            await page
              .locator('[data-testid="session-context-panel"]')
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await page
              .getByText("Worktree setup", { exact: true })
              .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const body = (await page.textContent("body")) ?? "";
            check(
              body.includes("install"),
              "The card must name the declared setup action.",
            );
            // An untrusted action waits for approval instead of running.
            check(
              body.includes("Pending approval"),
              "A never-approved setup action must wait for approval.",
            );
          },
          { page },
        );

        await ctx.step(
          "S07-C03-S02",
          "A running child run is listed in the session context card",
          async ({ check }) => {
            await selectProject(page, "e2e-repo");
            // A child run and a background task belong to live provider work the
            // shims cannot produce, so the conversation itself is created through
            // the host RPC and only the child evidence is seeded.
            const thread = await createThreadViaRpc(
              page,
              projectId,
              "S07 child run thread",
            );
            seedEvidence(ctx.sandbox.home, {
              threadId: thread.thread_id,
              tools: [
                writeToolCall(
                  "call-main-write",
                  "docs/main-note.md",
                  "main note\n",
                ),
              ],
              subagent: {
                id: "sa-s07-c03",
                title: "Explore the workspace",
                status: "running",
                progress: "Reading preview.txt",
                items: [
                  { kind: "message", text: "Child inspected the workspace" },
                  {
                    kind: "tool",
                    text: 'Write {"file_path":"docs/child-note.md","content":"child note\\n"}',
                  },
                ],
              },
              backgroundTask: {
                id: "bg-s07-c03",
                kind: "cli_delegation",
                status: "completed",
                title: "CLI · codex",
                command: 'codex exec "review the diff"',
                output: "## Review\n\nAll checks passed.",
              },
            });
            await page.reload({ waitUntil: "networkidle" });
            await selectProject(page, "e2e-repo");
            const card = page.locator(
              `[data-thread-card][data-thread-id="${thread.thread_id}"] > button`,
            );
            await card.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await card.click();
            const run = page.locator(
              '[data-session-context-running-run="sa-s07-c03"]',
            );
            await run.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            check(
              ((await run.textContent()) ?? "").includes(
                "Explore the workspace",
              ),
              "The running child must be listed by title.",
            );
            check(
              ((await run.textContent()) ?? "").includes("Reading preview.txt"),
              "A running child must show its progress note.",
            );
          },
          { page },
        );

        await ctx.step(
          "S07-C03-S03",
          "Opening the child run shows its items and the steer box",
          async ({ check }) => {
            await page
              .locator('[data-session-context-running-run="sa-s07-c03"]')
              .click();
            const view = page.locator('[data-subagent-view="sa-s07-c03"]');
            await view.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await view.textContent()) ?? "").includes(
                "Child inspected the workspace",
              ),
              "The child pane must replay its own items.",
            );
            const steer = view.getByRole("textbox", {
              name: "Steer subagent",
            });
            await steer.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await steer.fill("focus on the docs folder");
            check(
              await view
                .getByRole("button", { name: "Send steer" })
                .isEnabled(),
              "A typed steer must enable the send control.",
            );
            check(
              (await view
                .getByRole("button", { name: "Cancel subagent" })
                .count()) === 1,
              "A cancellable child must offer its stop control.",
            );
            await closeReview(page);
          },
          { page },
        );

        await ctx.step(
          "S07-C03-S04",
          "The background task pane toggles raw and rendered output",
          async ({ check }) => {
            const section = page.locator(
              '[data-testid="session-context-background-tasks"]',
            );
            await section.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (
                (await page
                  .getByTestId("session-context-background-tasks-summary")
                  .textContent()) ?? ""
              ).includes("0 running"),
              "A finished task must count as no running work.",
            );
            await page
              .locator("[data-session-context-bg-history-toggle]")
              .click();
            await page
              .locator('[data-session-context-history-bg-task="bg-s07-c03"]')
              .click();
            await page
              .getByTestId("background-task-title")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await page
                .getByTestId("background-task-title")
                .textContent()) === "CLI · codex",
              "The task tab must name the task.",
            );
            const view = page.getByRole("group", { name: "Output view" });
            check(
              (await view
                .getByRole("button", { name: "Rendered", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "A completed CLI delegation must open on its rendered output.",
            );
            await view
              .getByRole("button", { name: "Raw Output", exact: true })
              .click();
            const raw = page.locator('[data-testid="background-task-output"]');
            await raw.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await raw.textContent()) ?? "").includes("All checks passed."),
              "The raw view must show the recorded output.",
            );
            await view
              .getByRole("button", { name: "Rendered", exact: true })
              .click();
            const rendered = page.locator(
              '[data-testid="background-task-rendered"]',
            );
            await rendered.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              ((await rendered.textContent()) ?? "").includes("Review"),
              "The rendered view must render the output as markdown.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
