// S04 — Timeline markdown and streaming.
//
// The deterministic Codex fixture answers `markdown showcase` with one GFM
// document (heading, list, table, fenced code) and, in `long` mode, a streamed
// answer long enough to overflow. The follow-on-scroll sequence, the stop
// control and the composer-width `Run interrupted` notice are driven against
// the current timeline contract (`data-testid="virtual-timeline-scroll"`).

import {
  DEFAULT_TIMEOUT,
  ensureBaseline,
  helloCount,
  LONG_TIMEOUT,
  newDraftThread,
  readDownload,
  selectCodexModel,
  selectProject,
  startNewThread,
  submitViaForm,
  waitForThreadIdle,
  waitHello,
} from "../helpers.js";
import { defineCase, defineSuite, delay } from "../suite-context.js";

const TIMELINE = '[data-testid="virtual-timeline-scroll"]';

/** Sends the deterministic Markdown showcase on a fresh thread. */
async function sendMarkdownShowcase(page) {
  await selectProject(page, "e2e-repo");
  await newDraftThread(page);
  await selectCodexModel(page);
  await submitViaForm(page, "markdown showcase");
  await page
    .getByRole("heading", { name: "Release notes", exact: true, level: 2 })
    .waitFor({ state: "visible", timeout: LONG_TIMEOUT });
  await waitForThreadIdle(page);
}

export default defineSuite({
  id: "S04",
  title: "Timeline markdown and streaming",
  description:
    "GFM rendering, code-block and message controls, bottom follow while streaming, and the user stop notice.",
  feature: "src/features/thread",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S04-C01",
      title: "The markdown showcase renders as semantic GFM",
      tags: ["timeline", "markdown"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const assistant = page.locator('[data-message-author="assistant"]');

        await ctx.step(
          "S04-C01-S01",
          "A markdown reply renders its heading and settles back to Idle",
          async ({ check }) => {
            await sendMarkdownShowcase(page);
            check(
              (await page
                .getByRole("heading", {
                  name: "Release notes",
                  exact: true,
                  level: 2,
                })
                .count()) === 1,
              "The assistant reply must render one level-2 heading.",
            );
            check(
              (await assistant.count()) === 1,
              "The thread must hold exactly one assistant message.",
            );
          },
        );

        await ctx.step(
          "S04-C01-S02",
          "List, GFM table and fenced code are semantic elements",
          async ({ check }) => {
            check(
              (await assistant.locator("li").count()) === 3,
              "The assistant Markdown reply did not render three list items.",
            );
            const table = page.getByRole("table");
            check(
              (await table.count()) === 1,
              "The assistant Markdown table was not rendered as a table.",
            );
            check(
              (await table
                .getByRole("columnheader", { name: "Area", exact: true })
                .count()) === 1,
              "The Markdown table is missing the Area header.",
            );
            check(
              (await table
                .getByRole("columnheader", { name: "Status", exact: true })
                .count()) === 1,
              "The Markdown table is missing the Status header.",
            );
            const code = assistant.locator("pre code").first();
            check(
              ((await code.textContent()) ?? "").includes("const answer = 42;"),
              "The fenced code block lost its content.",
            );
            check(
              !((await assistant.textContent()) ?? "").includes(
                "## Release notes",
              ),
              "A literal Markdown heading survived in the assistant reply.",
            );
          },
        );

        await ctx.step(
          "S04-C01-S03",
          "The code block and the reply expose their own copy and save controls",
          async ({ check }) => {
            const block = assistant.locator("[data-language]").first();
            check(
              (await block.getAttribute("data-language")) === "ts",
              "The fenced code block lost its language label.",
            );
            check(
              (await block
                .getByRole("button", { name: "Copy", exact: true })
                .count()) === 1,
              "The code block must offer its own copy control.",
            );
            check(
              (await block
                .getByRole("button", { name: "Wrap", exact: true })
                .count()) === 1,
              "The code block must offer its own per-block wrap control.",
            );
            await assistant.hover();
            check(
              (await page
                .getByRole("button", {
                  name: "Save as Markdown file",
                  exact: true,
                })
                .count()) === 1,
              "The assistant reply must offer Save as Markdown file.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S04-C02",
      title: "Streaming follow, pause on scroll-up and the user stop",
      tags: ["timeline", "streaming"],
      timeout: 300_000,
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const providers = ctx.sandbox.providers;
        const readScroll = () =>
          page.evaluate((selector) => {
            const element = document.querySelector(selector);
            if (!element) return null;
            return {
              top: element.scrollTop,
              max: element.scrollHeight - element.clientHeight,
              distance:
                element.scrollHeight - element.clientHeight - element.scrollTop,
              overflowY: getComputedStyle(element).overflowY,
            };
          }, TIMELINE);

        await selectProject(page, "e2e-repo");
        await newDraftThread(page);
        await selectCodexModel(page);

        await ctx.step(
          "S04-C02-S01",
          "A long answer streams while the timeline follows the bottom",
          async ({ check }) => {
            providers.setCodexMode("long");
            await submitViaForm(page, "long streaming follow probe");
            await page.waitForFunction(
              (selector) => {
                const element = document.querySelector(selector);
                return (
                  element !== null &&
                  element.scrollHeight - element.clientHeight > 600
                );
              },
              TIMELINE,
              { timeout: LONG_TIMEOUT },
            );
            const scroll = await readScroll();
            check(scroll !== null, "The virtual timeline scroller is missing.");
            check(
              scroll.distance <= 4,
              `A streaming answer must keep the bottom in view: ${JSON.stringify(scroll)}.`,
            );
          },
        );

        await ctx.step(
          "S04-C02-S02",
          "Scrolling up pauses the follow while the answer keeps growing",
          async ({ check }) => {
            const box = await page.locator(TIMELINE).boundingBox();
            check(box !== null, "Timeline bounding box missing.");
            await page.mouse.move(
              box.x + box.width / 2,
              box.y + box.height / 2,
            );
            for (let step = 0; step < 20; step += 1) {
              await page.mouse.wheel(0, -1200);
              await delay(40);
              const scroll = await readScroll();
              check(scroll !== null, "Timeline scroller disappeared.");
              if (scroll.distance > 400) break;
            }
            const pausedBefore = await readScroll();
            await delay(450);
            const pausedAfter = await readScroll();
            check(
              pausedAfter.max > pausedBefore.max,
              "The long answer stopped streaming before the pause check.",
            );
            check(
              pausedAfter.distance > 400,
              `Scrolling up did not pause following: ${JSON.stringify(pausedAfter)}.`,
            );
          },
        );

        await ctx.step(
          "S04-C02-S03",
          "Returning to the bottom resumes the follow",
          async ({ check }) => {
            for (let step = 0; step < 40; step += 1) {
              await page.mouse.wheel(0, 4000);
              await delay(40);
              const scroll = await readScroll();
              check(scroll !== null, "Timeline scroller disappeared.");
              if (scroll.distance <= 4) break;
            }
            const resumedBefore = await readScroll();
            await delay(500);
            const resumedAfter = await readScroll();
            check(
              resumedAfter.max > resumedBefore.max,
              "The long answer stopped streaming before the resume check.",
            );
            check(
              resumedAfter.distance <= 80,
              `Returning to the bottom did not resume following: ${JSON.stringify(resumedAfter)}.`,
            );
            check(
              resumedAfter.top >
                resumedBefore.top +
                  (resumedAfter.max - resumedBefore.max) * 0.5,
              `Following resumed but did not keep up: before=${JSON.stringify(resumedBefore)} after=${JSON.stringify(resumedAfter)}.`,
            );
          },
        );

        await ctx.step(
          "S04-C02-S04",
          "The timeline owns the overflow and the window never scrolls",
          async ({ check }) => {
            const metrics = await page.evaluate((selector) => {
              const element = document.querySelector(selector);
              return {
                hasTimeline: element !== null,
                overflowY:
                  element === null ? null : getComputedStyle(element).overflowY,
                timelineScrolls:
                  element === null
                    ? false
                    : element.scrollHeight > element.clientHeight + 1,
                timelineTop: element === null ? 0 : element.scrollTop,
                windowTop:
                  document.scrollingElement === null
                    ? 0
                    : document.scrollingElement.scrollTop,
              };
            }, TIMELINE);
            check(
              metrics.hasTimeline,
              "The virtual timeline scroller is missing.",
            );
            check(
              metrics.overflowY === "auto" && metrics.timelineScrolls,
              `The timeline must own the vertical overflow: ${JSON.stringify(metrics)}.`,
            );
            check(
              metrics.timelineTop > 0,
              "The wheel interaction must have scrolled the timeline itself.",
            );
            check(
              metrics.windowTop === 0,
              "History scrolling must never move the window.",
            );
          },
        );

        await ctx.step(
          "S04-C02-S05",
          "The Stop control ends the turn with Run interrupted · Stopped by user",
          async ({ check }) => {
            await waitForThreadIdle(page);
            providers.setCodexMode("long");
            await submitViaForm(page, "stop probe turn");
            const stop = page.getByRole("button", {
              name: "Stop",
              exact: true,
            });
            await stop.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            await delay(150);
            await stop.click();
            const notice = page
              .getByRole("status")
              .filter({ hasText: "Run interrupted" });
            await notice.waitFor({ state: "visible", timeout: LONG_TIMEOUT });
            const text = (await notice.textContent()) ?? "";
            check(
              text.includes("Stopped by user"),
              `The stop notice must name the outcome: ${JSON.stringify(text)}.`,
            );
          },
        );

        await ctx.step(
          "S04-C02-S06",
          "A fresh fast-mode thread after the stop answers deterministically",
          async ({ check }) => {
            providers.setCodexMode("fast");
            await startNewThread(page, "e2e-repo");
            await selectCodexModel(page);
            const before = await helloCount(page);
            await submitViaForm(page, "after stop probe");
            await waitHello(page, before + 1);
            await waitForThreadIdle(page);
            check(
              ((await page.locator("body").textContent()) ?? "").includes(
                "hello from fake",
              ),
              "A new thread after a stopped turn must still answer.",
            );
          },
        );
      },
    }),

    defineCase({
      id: "S04-C03",
      title: "Code block copy and reply save-as-Markdown",
      tags: ["timeline", "markdown", "clipboard"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const host = ctx.sandbox.primaryHost;
        const assistant = page.locator('[data-message-author="assistant"]');

        await ctx.step(
          "S04-C03-S01",
          "A fresh thread renders one settled markdown reply",
          async ({ check }) => {
            await sendMarkdownShowcase(page);
            check(
              (await assistant.count()) === 1,
              "The thread must hold exactly one assistant message.",
            );
            await page
              .context()
              .grantPermissions(["clipboard-read", "clipboard-write"], {
                origin: host.baseUrl,
              });
            await page.bringToFront();
          },
        );

        await ctx.step(
          "S04-C03-S02",
          "The code block copies exactly its fence body",
          async ({ check }) => {
            const block = assistant.locator("[data-language]").first();
            await block
              .getByRole("button", { name: "Copy", exact: true })
              .click();
            const copied = await page.evaluate(() =>
              navigator.clipboard.readText(),
            );
            check(
              copied === "const answer = 42;",
              `The code block copied ${JSON.stringify(copied)}.`,
            );
            await block
              .getByText("Copied", { exact: true })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
        );

        await ctx.step(
          "S04-C03-S03",
          "Save as Markdown downloads the rendered reply with its raw Markdown",
          async ({ check }) => {
            await assistant.hover();
            const [download] = await Promise.all([
              page.waitForEvent("download", { timeout: DEFAULT_TIMEOUT }),
              page
                .getByRole("button", {
                  name: "Save as Markdown file",
                  exact: true,
                })
                .click(),
            ]);
            check(
              /\.md$/.test(download.suggestedFilename()),
              `The saved reply was named ${download.suggestedFilename()}.`,
            );
            const text = await readDownload(download);
            check(
              text.includes("## Release notes") &&
                text.includes("const answer = 42;"),
              "The saved Markdown does not carry the reply body.",
            );
          },
        );

        await ctx.step(
          "S04-C03-S04",
          "Copy message puts the reply Markdown on the clipboard",
          async ({ check }) => {
            await assistant.hover();
            await page
              .getByRole("button", { name: "Copy message", exact: true })
              .click();
            const copied = await page.evaluate(() =>
              navigator.clipboard.readText(),
            );
            check(
              copied.includes("## Release notes") &&
                copied.includes("- Faster startup"),
              "Copy message did not copy the reply Markdown.",
            );
          },
        );
      },
    }),
  ],
});
