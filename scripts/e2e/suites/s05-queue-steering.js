// S05 — Queue and steering.
//
// The current composer has no Queue/Steer toggle: Enter while a turn runs
// queues the follow-up (`queue_after_active`), and the host keeps the queue
// independently of the page. The queue bar contract (edit, move, drag,
// promote, hold/resume, cancel) comes from src/features/thread/QueueBar.tsx and
// docs/workbench-contracts.md; the hold uses the public `turn_cancel`
// `hold_queue` surface, which is the command the `Stop & hold queue` control
// sends.

import {
  acceptedCommandData,
  apiJson,
  DEFAULT_TIMEOUT,
  ensureBaseline,
  LONG_TIMEOUT,
  newDraftThread,
  projectIdByName,
  selectCodexModel,
  selectProject,
  submitViaForm,
  waitForBodyText,
  waitForThreadIdle,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const QUEUE = 'section[aria-label="Queued turns"]';
const TIMELINE = '[data-testid="virtual-timeline-scroll"]';

/** Queued rows currently mounted in the queue bar. */
function queueRows(page) {
  return page.locator(`${QUEUE} ul li`);
}

/** Queued message texts in their current order. */
function queueTexts(page) {
  return page.locator(`${QUEUE} ul li`).allTextContents();
}

/** Submits one follow-up while a turn runs; Enter queues behind it. */
async function queueMessage(page, text) {
  const before = await queueRows(page).count();
  const textbox = page.getByRole("textbox", { name: "Message" });
  await textbox.fill(text);
  await textbox.press("Enter");
  await page.waitForFunction(
    ({ selector, count }) =>
      document.querySelectorAll(`${selector} ul li`).length > count,
    { selector: QUEUE, count: before },
    { timeout: DEFAULT_TIMEOUT },
  );
}

/** Finds the thread that currently owns an active turn in one project. */
async function activeTurn(page, projectId) {
  const threadsResponse = await apiJson(
    page,
    `/api/projects/${projectId}/threads`,
  );
  const threads = Array.isArray(threadsResponse)
    ? threadsResponse
    : threadsResponse.threads;
  for (const thread of threads) {
    const turnsResponse = await apiJson(
      page,
      `/api/threads/${thread.thread_id}/turns`,
    );
    const turns = Array.isArray(turnsResponse)
      ? turnsResponse
      : turnsResponse.turns;
    const active = turns.find((turn) =>
      ["preparing", "running", "waiting_approval"].includes(turn.status),
    );
    if (active) return { threadId: thread.thread_id, turnId: active.turn_id };
  }
  return null;
}

/** Issues the same hold command the `Stop & hold queue` control sends. */
async function holdQueue(page, projectId) {
  const active = await activeTurn(page, projectId);
  if (!active) throw new Error("No active turn was found to hold the queue.");
  await acceptedCommandData(page, "turn_cancel", {
    thread_id: active.threadId,
    turn_id: active.turnId,
    hold_queue: true,
  });
  return active;
}

/** Finds the thread in one project that currently owns queued turns. */
async function threadWithQueuedTurns(page, projectId) {
  const threadsResponse = await apiJson(
    page,
    `/api/projects/${projectId}/threads`,
  );
  const threads = Array.isArray(threadsResponse)
    ? threadsResponse
    : threadsResponse.threads;
  for (const thread of threads) {
    const turnsResponse = await apiJson(
      page,
      `/api/threads/${thread.thread_id}/turns`,
    );
    const turns = Array.isArray(turnsResponse)
      ? turnsResponse
      : turnsResponse.turns;
    if (turns.some((turn) => turn.status === "queued")) return thread;
  }
  return null;
}

/** Starts a long anchor turn and waits for the composer's stop control. */
async function startLongAnchor(page, providers, text) {
  providers.setCodexMode("long");
  await submitViaForm(page, text);
  await page
    .getByRole("button", { name: "Stop", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
}

/**
 * Starts an anchor turn that waits for approval. The run never completes on
 * its own, so the queue stays observable while it is inspected and promoted.
 */
async function startApprovalAnchor(page, providers, text) {
  providers.setCodexMode("slow-approval");
  await submitViaForm(page, text);
  await page
    .getByRole("button", { name: "Approve", exact: true })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
}

/** Removes the decorative composer overlay that overlaps the queue controls. */
async function dismissSeasonal(page) {
  const hide = page.getByRole("button", {
    name: "Hide Seasonal Effects",
    exact: true,
  });
  if ((await hide.count()) > 0) {
    await hide
      .first()
      .click({ force: true })
      .catch(() => undefined);
    await page.waitForTimeout(450);
  }
}

export default defineSuite({
  id: "S05",
  title: "Queue and steering",
  description:
    "Queued follow-ups behind a running turn: isolation, edits, reordering, promotion, hold/resume and cancellation.",
  feature: "src/features/thread",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S05-C01",
      title: "Queued follow-ups stay isolated and can be edited and reordered",
      tags: ["queue"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        await dismissSeasonal(page);
        const providers = ctx.sandbox.providers;
        const projectId = await projectIdByName(page, "e2e-repo");

        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        await selectCodexModel(page);

        await ctx.step(
          "S05-C01-S01",
          "A long anchor turn is running",
          async ({ check }) => {
            await startLongAnchor(page, providers, "queue anchor turn");
            check(
              (await page
                .getByRole("button", { name: "Stop", exact: true })
                .count()) === 1,
              "The running turn must expose the stop control.",
            );
          },
        );

        await ctx.step(
          "S05-C01-S02",
          "Three follow-ups queue beside the timeline and the queue is held",
          async ({ check }) => {
            await queueMessage(page, "queued alpha");
            await queueMessage(page, "queued beta");
            await queueMessage(page, "queued gamma");
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 3,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const timelineText =
              (await page.locator(TIMELINE).textContent()) ?? "";
            check(
              !timelineText.includes("queued alpha") &&
                !timelineText.includes("queued beta") &&
                !timelineText.includes("queued gamma"),
              "Queued turns must not render in the timeline.",
            );
            check(
              (await page
                .getByRole("button", { name: "Promote to steer" })
                .count()) === 3,
              "Every queued item needs its promote control.",
            );
            await holdQueue(page, projectId);
            await page
              .getByRole("button", { name: "Resume queue" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await queueRows(page).count()) === 3,
              "Holding the queue must keep all three queued turns.",
            );
          },
        );

        await ctx.step(
          "S05-C01-S03",
          "An inline edit saves through the host before leaving edit mode",
          async ({ check }) => {
            await queueRows(page)
              .nth(0)
              .getByRole("button", { name: "Edit", exact: true })
              .click();
            const editor = page.getByRole("textbox", {
              name: "Queued message",
            });
            await editor.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await editor.fill("queued alpha edited");
            await page
              .locator(QUEUE)
              .getByRole("button", { name: "Save", exact: true })
              .click();
            await page.waitForFunction(
              () => {
                const row = document.querySelector(
                  'section[aria-label="Queued turns"] ul li',
                );
                return (
                  row !== null &&
                  (row.textContent ?? "").includes("queued alpha edited")
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await queueTexts(page))[0].includes("queued alpha edited"),
              "The saved edit did not reach the first queued row.",
            );
          },
        );

        await ctx.step(
          "S05-C01-S04",
          "Move down and Move up swap the queued order",
          async ({ check }) => {
            await queueRows(page)
              .nth(0)
              .getByRole("button", { name: "Move down", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Queued turns"] ul li span.truncate',
                  )
                  ?.textContent?.includes("queued beta") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            let order = await queueTexts(page);
            check(
              order[1].includes("queued alpha edited"),
              `Move down did not reorder: ${order.join(" | ")}`,
            );
            await queueRows(page)
              .nth(1)
              .getByRole("button", { name: "Move up", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Queued turns"] ul li span.truncate',
                  )
                  ?.textContent?.includes("queued alpha edited") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            order = await queueTexts(page);
            check(
              order[0].includes("queued alpha edited"),
              `Move up did not reorder: ${order.join(" | ")}`,
            );
          },
        );

        await ctx.step(
          "S05-C01-S05",
          "An HTML5 drag moves the last queued item to the front",
          async ({ check }) => {
            await queueRows(page)
              .nth(2)
              .locator('[title="Drag to reorder"]')
              .dragTo(queueRows(page).nth(0));
            await page.waitForFunction(
              () =>
                document
                  .querySelector(
                    'section[aria-label="Queued turns"] ul li span.truncate',
                  )
                  ?.textContent?.includes("queued gamma") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            const order = await queueTexts(page);
            check(
              order[0].includes("queued gamma"),
              `The drag did not reorder the queue: ${order.join(" | ")}`,
            );
          },
        );
      },
    }),

    defineCase({
      id: "S05-C02",
      title: "Queue attachments, promotion, hold/resume and cancellation",
      tags: ["queue", "attachments"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        await dismissSeasonal(page);
        const providers = ctx.sandbox.providers;
        const projectId = await projectIdByName(page, "e2e-repo");

        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        await selectCodexModel(page);

        await ctx.step(
          "S05-C02-S01",
          "An approval-waiting anchor turn keeps the thread running",
          async ({ check }) => {
            await startApprovalAnchor(page, providers, "steer anchor turn");
            check(
              (await page
                .getByRole("button", { name: "Approve", exact: true })
                .count()) === 1,
              "The approval-waiting turn must expose its approval card.",
            );
          },
        );

        await ctx.step(
          "S05-C02-S02",
          "A queued follow-up carries its attachment and one row can be cancelled",
          async ({ check }) => {
            await page.getByLabel("Attach file to message").setInputFiles({
              name: "queued-note.txt",
              mimeType: "text/plain",
              buffer: Buffer.from("queued attachment body\n"),
            });
            await page
              .getByRole("button", { name: "Remove queued-note.txt" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await queueMessage(page, "attachment carried by queue");
            await queueMessage(page, "queued delta");
            await queueMessage(page, "queued epsilon");
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 3,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await page.waitForFunction(
              () =>
                document
                  .querySelector('section[aria-label="Queued turns"]')
                  ?.textContent?.includes("queued-note.txt") === true,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await page
                .locator(`${QUEUE} [title="queued-note.txt"]`)
                .count()) >= 1,
              "The queued turn must render its attachment chip.",
            );
            const promote = page.getByRole("button", {
              name: "Promote to steer",
            });
            check(
              (await promote.count()) === 3,
              "Every queued item needs its promote control.",
            );
            check(
              (await promote.first().getAttribute("title")) ===
                "Promote to steer",
              "A steering-capable provider must label promotion Promote to steer.",
            );
            await queueRows(page)
              .filter({ hasText: "queued epsilon" })
              .getByRole("button", { name: "Delete", exact: true })
              .click();
            check(
              (await page.getByRole("dialog").count()) === 0,
              "Deleting a queued item must confirm inline instead of opening a dialog.",
            );
            const deletingRow = queueRows(page).filter({
              hasText: "queued epsilon",
            });
            const deleteConfirm = deletingRow.getByRole("button", {
              name: "Delete message",
              exact: true,
            });
            await deleteConfirm.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await deleteConfirm.click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 2,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              !(await queueTexts(page)).some((text) =>
                text.includes("queued epsilon"),
              ),
              "Deleting a queued item left it in the queue.",
            );
          },
        );

        await ctx.step(
          "S05-C02-S03",
          "Promote to steer moves one follow-up into the running turn",
          async ({ check }) => {
            await queueRows(page)
              .filter({ hasText: "queued delta" })
              .getByRole("button", { name: "Promote to steer", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 1,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await waitForBodyText(page, "queued delta");
            check(
              (await queueTexts(page))[0].includes(
                "attachment carried by queue",
              ),
              "The attachment follow-up must stay queued after the promotion.",
            );
          },
        );

        await ctx.step(
          "S05-C02-S04",
          "Stop & hold queue freezes the remaining follow-up",
          async ({ check }) => {
            const active = await holdQueue(page, projectId);
            check(
              Boolean(active),
              "The hold command must target the active turn.",
            );
            await page
              .getByRole("button", { name: "Resume queue" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await queueRows(page).count()) === 1,
              "Holding the queue must keep the remaining follow-up.",
            );
            check(
              (await queueTexts(page))[0].includes(
                "attachment carried by queue",
              ),
              "The held follow-up is not the attachment turn.",
            );
          },
        );

        await ctx.step(
          "S05-C02-S05",
          "Resume queue delivers the held follow-up with its attachment",
          async ({ check }) => {
            providers.setCodexMode("fast");
            await page.getByRole("button", { name: "Resume queue" }).click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 0,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);
            check(
              ((await page.locator(TIMELINE).textContent()) ?? "").includes(
                "queued-note.txt",
              ),
              "The resumed turn did not carry its attachment into the timeline.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S05-C03",
      title: "A held queue survives reload and refuses a blank edit",
      tags: ["queue"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        await dismissSeasonal(page);
        const providers = ctx.sandbox.providers;
        const projectId = await projectIdByName(page, "e2e-repo");
        let heldThreadId = null;

        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        await selectCodexModel(page);

        await ctx.step(
          "S05-C03-S01",
          "Two follow-ups queue behind a long turn",
          async ({ check }) => {
            await startLongAnchor(page, providers, "persisted queue anchor");
            check(
              (await page
                .getByRole("button", { name: "Stop", exact: true })
                .count()) === 1,
              "The running turn must expose the stop control.",
            );
          },
        );

        await ctx.step(
          "S05-C03-S02",
          "The queue is held with both follow-ups still queued",
          async ({ check }) => {
            await queueMessage(page, "queued alpha");
            await queueMessage(page, "queued beta");
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 2,
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            await holdQueue(page, projectId);
            await page
              .getByRole("button", { name: "Resume queue" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await queueRows(page).count()) === 2,
              "Holding the queue must keep both follow-ups.",
            );
            const held = await threadWithQueuedTurns(page, projectId);
            check(Boolean(held), "No thread owns the held queue.");
            heldThreadId = held.thread_id;
          },
        );

        await ctx.step(
          "S05-C03-S03",
          "A blank queued edit is refused and keeps the draft",
          async ({ check }) => {
            await queueRows(page)
              .nth(0)
              .getByRole("button", { name: "Edit", exact: true })
              .click();
            const editor = page.getByRole("textbox", {
              name: "Queued message",
            });
            await editor.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await editor.fill("");
            await page
              .locator(QUEUE)
              .getByRole("button", { name: "Save", exact: true })
              .click();
            const alert = page.getByRole("alert");
            await alert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              ((await alert.textContent()) ?? "").includes(
                "Enter a message before saving",
              ),
              "A blank queued edit must be refused with its own message.",
            );
            check(
              await editor.isVisible(),
              "A refused edit must keep the queued draft open.",
            );
            await page
              .locator(QUEUE)
              .getByRole("button", { name: "Cancel editing", exact: true })
              .click();
            await editor.waitFor({ state: "hidden", timeout: DEFAULT_TIMEOUT });
          },
        );

        await ctx.step(
          "S05-C03-S04",
          "The held queue is host state and survives a page reload",
          async ({ check }) => {
            await page.reload({ waitUntil: "networkidle" });
            await page
              .getByRole("button", { name: "Search threads", exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await selectProject(page, "e2e-repo");
            check(
              typeof heldThreadId === "string" && heldThreadId.length > 0,
              "The case did not record the thread that owns the queue.",
            );
            await page
              .locator(
                `[data-thread-card][data-thread-id="${heldThreadId}"] > button`,
              )
              .first()
              .click();
            await page
              .getByRole("button", { name: "Resume queue" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await queueRows(page).count()) === 2,
              "The reloaded thread must still list both queued turns.",
            );
          },
        );

        await ctx.step(
          "S05-C03-S05",
          "Resuming drains the held queue into the timeline",
          async ({ check }) => {
            providers.setCodexMode("fast");
            await page.getByRole("button", { name: "Resume queue" }).click();
            await page.waitForFunction(
              () =>
                document.querySelectorAll(
                  'section[aria-label="Queued turns"] ul li',
                ).length === 0,
              undefined,
              { timeout: LONG_TIMEOUT },
            );
            await waitForThreadIdle(page);
            const timelineText =
              (await page.locator(TIMELINE).textContent()) ?? "";
            check(
              timelineText.includes("queued alpha") &&
                timelineText.includes("queued beta"),
              "Both resumed follow-ups must appear in the timeline.",
            );
          },
        );
      },
    }),
  ],
});
