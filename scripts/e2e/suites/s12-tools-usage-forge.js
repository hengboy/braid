import { createServer } from "node:http";

import {
  DEFAULT_TIMEOUT,
  ensureBaseline,
  LONG_TIMEOUT,
  projectIdByName,
} from "../helpers.js";
import { defineCase, defineSuite, delay } from "../suite-context.js";

const REPO = "e2e-repo";
const URL_PREFIX = "https://github.com/braid-e2e/e2e-repo/";

/** The sidebar footer action that opens one host-wide tool page. */
function sidebarTool(page, name) {
  return page
    .locator('fieldset[aria-label="Sidebar actions"]')
    .getByRole("button", { name, exact: true });
}

/** Article rows of one project section on a tool page. */
function rowsOf(page, regionLabel) {
  return page.locator(`section[aria-label="${regionLabel}"] article`);
}

/** Number of recorded `gh` invocations whose argument list matches `needle`. */
function ghCallCount(ctx, needle) {
  return ctx.sandbox.providers.ghCalls().filter((line) => line.includes(needle))
    .length;
}

/** Polls the shim log until `minimum` matching calls have been recorded. */
async function waitForGhCalls(ctx, needle, minimum, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  let count = ghCallCount(ctx, needle);
  while (count < minimum && Date.now() < deadline) {
    await delay(100);
    count = ghCallCount(ctx, needle);
  }
  return count;
}

/** Waits for a tool-page project section to render `count` rows. */
async function waitForRows(page, regionLabel, count, timeout = LONG_TIMEOUT) {
  await page.waitForFunction(
    ({ label, wanted }) =>
      document.querySelectorAll(`section[aria-label="${label}"] article`)
        .length === wanted,
    { label: regionLabel, wanted: count },
    { timeout },
  );
}

/** Opens the project filter switcher and chooses one option by visible label. */
async function chooseProjectFilter(page, label) {
  await page.getByLabel("Filter projects").click();
  await page.getByRole("option", { name: label }).click();
}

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

/** Creates the project's browser space when absent and reports its origin. */
async function ensureProjectBrowserSpace(page, projectId) {
  const listed = await apiRequest(
    page,
    "GET",
    `/api/browser/spaces?project_id=${encodeURIComponent(projectId)}`,
  );
  if (!listed.ok) {
    throw new Error(
      `GET /api/browser/spaces failed: HTTP ${listed.status} ${listed.text}`,
    );
  }
  const existing = listed.data?.spaces ?? [];
  if (existing.length > 0) return { space: existing[0], created: false };
  const created = await apiRequest(page, "POST", "/api/browser/spaces", {
    project_id: projectId,
    name: REPO,
    display_mode: "headless",
  });
  if (!created.ok) {
    throw new Error(
      `POST /api/browser/spaces failed: HTTP ${created.status} ${created.text}`,
    );
  }
  return { space: created.data.space, created: true };
}

/** Patches one space policy to allow the local fixture origin and port. */
async function allowLocalOrigin(page, spaceId, local) {
  const fresh = await apiRequest(
    page,
    "GET",
    `/api/browser/spaces/${encodeURIComponent(spaceId)}`,
  );
  if (!fresh.ok) {
    throw new Error(
      `GET /api/browser/spaces/${spaceId} failed: HTTP ${fresh.status} ${fresh.text}`,
    );
  }
  const policy = fresh.data?.space?.policy ?? {};
  const updated = await apiRequest(
    page,
    "PATCH",
    `/api/browser/spaces/${encodeURIComponent(spaceId)}/policy`,
    {
      policy: {
        ...policy,
        allowed_localhost_ports: [
          ...new Set([...(policy.allowed_localhost_ports ?? []), local.port]),
        ],
        trusted_dev_origins: [
          ...new Set([...(policy.trusted_dev_origins ?? []), local.origin]),
        ],
      },
    },
  );
  if (!updated.ok) {
    throw new Error(
      `PATCH spaces/${spaceId}/policy failed: HTTP ${updated.status} ${updated.text}`,
    );
  }
}

/** Polls one space's sessions until one matches. */
async function waitForSpaceSession(
  page,
  spaceId,
  predicate,
  message,
  timeout = LONG_TIMEOUT,
) {
  const deadline = Date.now() + timeout;
  let seen = [];
  while (Date.now() < deadline) {
    const response = await apiRequest(
      page,
      "GET",
      `/api/browser/sessions?space_id=${encodeURIComponent(spaceId)}`,
    );
    const sessions = response.data?.sessions ?? [];
    seen = sessions.map((item) => ({
      url: item.url,
      title: item.title,
      status: item.status,
    }));
    const match = sessions.find(predicate);
    if (match) return match;
    await delay(150);
  }
  throw new Error(`${message} (sessions: ${JSON.stringify(seen)})`);
}

/** Deletes a browser space this case created. */
async function deleteBrowserSpace(page, spaceId) {
  try {
    await apiRequest(
      page,
      "DELETE",
      `/api/browser/spaces/${encodeURIComponent(spaceId)}`,
    );
  } catch {
    // Cleanup is best effort; the case result already carries the failure.
  }
}

/** Local fixture serving the forge-link target pages. */
function startForgeLinkServer() {
  const server = createServer((request, response) => {
    const url = new URL(request.url ?? "/", "http://127.0.0.1");
    const title = url.pathname.endsWith("/pull/42")
      ? "Forge Link In Built-in Browser"
      : url.pathname.endsWith("/issues/7")
        ? "Issue Link In Built-in Browser"
        : null;
    if (!title) {
      response.writeHead(404, { "content-type": "text/plain" });
      response.end("not found");
      return;
    }
    response.writeHead(200, {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
    });
    response.end(
      `<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>${title}</title></head>
<body><h1>${title}</h1></body>
</html>`,
    );
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      resolve({
        origin: `http://127.0.0.1:${port}`,
        port,
        async close() {
          server.closeAllConnections?.();
          await new Promise((done) => server.close(() => done()));
        },
      });
    });
  });
}

export default defineSuite({
  id: "S12",
  title: "Tools usage forge",
  description:
    "Usage periods and views, live forge reads and the per-project unavailable state.",
  feature: "src/features/tools",
  cases: [
    defineCase({
      id: "S12-C01",
      title: "Usage periods, metric tabs and Back",
      tags: ["core"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const usageButton = sidebarTool(page, "Usage");

        await ctx.step(
          "S12-C01-S01",
          "Open the Usage page on its default period",
          async ({ check }) => {
            await usageButton.click();
            const usage = page.getByRole("region", { name: "Usage" });
            await usage.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await usage
                .getByRole("button", { name: "Last 30 days", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "Usage did not open on the default 30-day period.",
            );
            let text = "";
            for (let attempt = 0; attempt < 100; attempt += 1) {
              text = (await usage.textContent()) ?? "";
              if (text.length > 0 && !/Loading usage/i.test(text)) break;
              await delay(100);
            }
            check(
              /tokens|cost|no usage/i.test(text),
              `Usage rendered neither totals nor its empty state: ${JSON.stringify(text.slice(0, 160))}`,
            );
            check(
              (await usageButton.getAttribute("aria-pressed")) === "true",
              "The sidebar Usage control did not mark itself active.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C01-S02",
          "Switch periods and metric tabs",
          async ({ check }) => {
            const usage = page.getByRole("region", { name: "Usage" });
            await usage
              .getByRole("button", { name: "Last 7 days", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[aria-label="Last 7 days"]')
                  ?.getAttribute("aria-pressed") === "true",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await usage
                .getByRole("button", { name: "Last 7 days", exact: true })
                .getAttribute("aria-pressed")) === "true",
              "The 7-day period did not become active.",
            );
            await usage
              .getByRole("button", { name: "Last 90 days", exact: true })
              .click();
            await page.waitForFunction(
              () =>
                document
                  .querySelector('[aria-label="Last 90 days"]')
                  ?.getAttribute("aria-pressed") === "true" &&
                document
                  .querySelector('[aria-label="Last 7 days"]')
                  ?.getAttribute("aria-pressed") === "false",
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await usage
                .getByRole("button", { name: "Last 90 days", exact: true })
                .getAttribute("aria-pressed")) === "true" &&
                (await usage
                  .getByRole("button", { name: "Last 7 days", exact: true })
                  .getAttribute("aria-pressed")) === "false",
              "The 90-day period did not replace the 7-day selection.",
            );
            const cost = usage.getByRole("tab", {
              name: "Cost",
              exact: true,
            });
            const tokens = usage.getByRole("tab", {
              name: "Tokens",
              exact: true,
            });
            await cost.click();
            await page.waitForFunction(
              () => {
                const tabs = Array.from(
                  document.querySelectorAll('[role="tab"]'),
                );
                const byName = (name) =>
                  tabs.find((tab) => tab.textContent?.trim() === name);
                return (
                  byName("Cost")?.getAttribute("aria-selected") === "true" &&
                  byName("Tokens")?.getAttribute("aria-selected") === "false"
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await cost.getAttribute("aria-selected")) === "true" &&
                (await tokens.getAttribute("aria-selected")) === "false",
              "The Cost tab did not become selected.",
            );
            await tokens.click();
            await page.waitForFunction(
              () => {
                const tabs = Array.from(
                  document.querySelectorAll('[role="tab"]'),
                );
                const byName = (name) =>
                  tabs.find((tab) => tab.textContent?.trim() === name);
                return (
                  byName("Tokens")?.getAttribute("aria-selected") === "true" &&
                  byName("Cost")?.getAttribute("aria-selected") === "false"
                );
              },
              undefined,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (await tokens.getAttribute("aria-selected")) === "true" &&
                (await cost.getAttribute("aria-selected")) === "false",
              "The Tokens tab did not become selected.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C01-S03",
          "Return to the workspace from Usage",
          async ({ check }) => {
            const usage = page.getByRole("region", { name: "Usage" });
            await usage
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await usage.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await usage.count()) === 0,
              "Back did not close the Usage page.",
            );
            await page
              .getByRole("textbox", { name: "Message" })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              (await usageButton.getAttribute("aria-pressed")) === "false",
              "The Usage control stayed active after Back.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C01-S04",
          "Open the footer update center and close it",
          async ({ check }) => {
            const actions = page.locator(
              'fieldset[aria-label="Sidebar actions"]',
            );
            const buttons = actions.getByRole("button");
            const labels = await buttons.evaluateAll((nodes) =>
              nodes.map((node) => node.getAttribute("aria-label") ?? ""),
            );
            check(
              labels.join("|") ===
                "Worktrees|Pull requests|Issues|Usage|Updates|Settings",
              `The footer groups changed order: ${JSON.stringify(labels)}`,
            );
            check(
              (await page
                .getByRole("button", { name: "Provider updates", exact: true })
                .count()) === 0,
              "The removed provider update pill is still rendered.",
            );
            const trigger = sidebarTool(page, "Updates");
            await trigger.click();
            const dialog = page.getByRole("dialog", {
              name: "Updates",
              exact: true,
            });
            await dialog.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await trigger.getAttribute("aria-expanded")) === "true",
              "The Updates trigger did not report its open popover.",
            );
            check(
              await dialog
                .getByRole("heading", { name: "Agent tools", exact: true })
                .isVisible(),
              "The update center did not render the Agent tools section.",
            );
            check(
              await dialog
                .locator("header")
                .getByRole("button", {
                  name: "Check all updates",
                  exact: true,
                })
                .isVisible(),
              "The update center is missing its refresh control.",
            );
            await dialog
              .getByRole("button", { name: "Close updates", exact: true })
              .click();
            await dialog.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            check(
              (await trigger.getAttribute("aria-expanded")) === "false",
              "Closing the update center left the trigger expanded.",
            );
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S12-C02",
      title: "Live forge rows, search, sort, filter and refresh",
      tags: ["forge"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const providers = ctx.sandbox.providers;
        providers.setGhMode("ok");

        await ctx.step(
          "S12-C02-S01",
          "Search and sort the e2e-repo pull requests",
          async ({ check }) => {
            await sidebarTool(page, "Pull requests").click();
            const region = page.getByRole("region", {
              name: "Pull requests",
              exact: true,
            });
            await region.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const repo = page.getByRole("region", {
              name: `${REPO} pull requests`,
            });
            await repo.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await waitForRows(page, `${REPO} pull requests`, 2);
            check(
              (await rowsOf(page, `${REPO} pull requests`).count()) === 2,
              "The pull-request page did not render both shim rows.",
            );
            const hrefs = await repo
              .getByRole("link")
              .evaluateAll((nodes) =>
                nodes.map((node) => node.getAttribute("href") ?? ""),
              );
            check(
              hrefs.length === 2 &&
                hrefs.every((href) => href.startsWith(URL_PREFIX)),
              `Pull-request links are not forge URLs: ${JSON.stringify(hrefs)}`,
            );
            check(
              hrefs.some((href) => href.endsWith("/pull/42")) &&
                hrefs.some((href) => href.endsWith("/pull/41")),
              "The pull-request links do not name both shim rows.",
            );
            check(
              (await page.getByLabel("Sort pull requests").inputValue()) ===
                "recent" &&
                (
                  (await rowsOf(page, `${REPO} pull requests`)
                    .first()
                    .textContent()) ?? ""
                ).includes("#42"),
              "The Recent sort did not keep the host row order.",
            );

            await page.getByLabel("Search pull requests").fill("document");
            await waitForRows(page, `${REPO} pull requests`, 1);
            check(
              (
                (await rowsOf(page, `${REPO} pull requests`)
                  .first()
                  .textContent()) ?? ""
              ).includes("#41"),
              "The pull-request search did not narrow to the document row.",
            );
            await page.getByLabel("Search pull requests").fill("");
            await waitForRows(page, `${REPO} pull requests`, 2);

            await page.getByLabel("Sort pull requests").selectOption("title");
            await page.waitForFunction(
              (repoName) =>
                document
                  .querySelector(
                    `section[aria-label="${repoName} pull requests"] article`,
                  )
                  ?.textContent?.includes("#41") === true,
              REPO,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (
                (await rowsOf(page, `${REPO} pull requests`)
                  .first()
                  .textContent()) ?? ""
              ).includes("#41"),
              "The Title sort did not order the document row first.",
            );
            await page.getByLabel("Sort pull requests").selectOption("recent");
            await page.waitForFunction(
              (repoName) =>
                document
                  .querySelector(
                    `section[aria-label="${repoName} pull requests"] article`,
                  )
                  ?.textContent?.includes("#42") === true,
              REPO,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (
                (await rowsOf(page, `${REPO} pull requests`)
                  .first()
                  .textContent()) ?? ""
              ).includes("#42"),
              "Switching back to Recent did not restore the host order.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C02-S02",
          "Filter by project and refresh the pull requests",
          async ({ check }) => {
            await chooseProjectFilter(page, REPO);
            await waitForRows(page, `${REPO} pull requests`, 2);
            check(
              (await rowsOf(page, `${REPO} pull requests`).count()) === 2,
              "The project filter dropped the e2e-repo rows.",
            );
            await chooseProjectFilter(page, "All projects");
            const before = ghCallCount(ctx, "pr list");
            await page
              .getByRole("region", { name: "Pull requests", exact: true })
              .getByRole("button", { name: "Sync", exact: true })
              .click();
            const after = await waitForGhCalls(ctx, "pr list", before + 1);
            check(
              after > before,
              `Sync did not re-run gh pr list (${before} -> ${after}).`,
            );
            const region = page.getByRole("region", {
              name: "Pull requests",
              exact: true,
            });
            await region
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await region.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );

        await ctx.step(
          "S12-C02-S03",
          "Search, sort and refresh the e2e-repo issues",
          async ({ check }) => {
            await sidebarTool(page, "Issues").click();
            const region = page.getByRole("region", {
              name: "Issues",
              exact: true,
            });
            await region.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const repo = page.getByRole("region", {
              name: `${REPO} issues`,
            });
            await repo.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await waitForRows(page, `${REPO} issues`, 2);
            check(
              (await rowsOf(page, `${REPO} issues`).count()) === 2,
              "The issue page did not render both shim rows.",
            );
            const hrefs = await repo
              .getByRole("link")
              .evaluateAll((nodes) =>
                nodes.map((node) => node.getAttribute("href") ?? ""),
              );
            check(
              hrefs.length === 2 &&
                hrefs.every((href) => href.startsWith(URL_PREFIX)),
              `Issue links are not forge URLs: ${JSON.stringify(hrefs)}`,
            );
            check(
              hrefs.some((href) => href.endsWith("/issues/7")) &&
                hrefs.some((href) => href.endsWith("/issues/3")),
              "The issue links do not name both shim rows.",
            );
            check(
              (await page.getByLabel("Sort issues").inputValue()) ===
                "recent" &&
                (
                  (await rowsOf(page, `${REPO} issues`)
                    .first()
                    .textContent()) ?? ""
                ).includes("#7"),
              "The Recent sort did not keep the host row order.",
            );

            await page.getByLabel("Search issues").fill("search coverage");
            await waitForRows(page, `${REPO} issues`, 1);
            check(
              (
                (await rowsOf(page, `${REPO} issues`).first().textContent()) ??
                ""
              ).includes("#3"),
              "The issue search did not narrow to the search-coverage row.",
            );
            await page.getByLabel("Search issues").fill("");
            await waitForRows(page, `${REPO} issues`, 2);

            await page.getByLabel("Sort issues").selectOption("title");
            await page.waitForFunction(
              (repoName) =>
                document
                  .querySelector(
                    `section[aria-label="${repoName} issues"] article`,
                  )
                  ?.textContent?.includes("#3") === true,
              REPO,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (
                (await rowsOf(page, `${REPO} issues`).first().textContent()) ??
                ""
              ).includes("#3"),
              "The Title sort did not order the add-search row first.",
            );
            await page.getByLabel("Sort issues").selectOption("recent");
            await page.waitForFunction(
              (repoName) =>
                document
                  .querySelector(
                    `section[aria-label="${repoName} issues"] article`,
                  )
                  ?.textContent?.includes("#7") === true,
              REPO,
              { timeout: DEFAULT_TIMEOUT },
            );
            check(
              (
                (await rowsOf(page, `${REPO} issues`).first().textContent()) ??
                ""
              ).includes("#7"),
              "Switching back to Recent did not restore the host order.",
            );

            const before = ghCallCount(ctx, "issue list");
            await region
              .getByRole("button", { name: "Sync", exact: true })
              .click();
            const after = await waitForGhCalls(ctx, "issue list", before + 1);
            check(
              after > before,
              `Sync did not re-run gh issue list (${before} -> ${after}).`,
            );
            await region
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await region.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S12-C03",
      title: "Forge unavailable state and provider restore",
      tags: ["forge"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const providers = ctx.sandbox.providers;

        await ctx.step(
          "S12-C03-S01",
          "Show the per-project pull-request unavailable state",
          async ({ check }) => {
            providers.setGhMode("fail");
            const before = ghCallCount(ctx, "pr list");
            await sidebarTool(page, "Pull requests").click();
            const region = page.getByRole("region", {
              name: "Pull requests",
              exact: true,
            });
            await region.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const repo = page.getByRole("region", {
              name: `${REPO} pull requests`,
            });
            await repo
              .getByText("Pull requests are unavailable for this project.", {
                exact: true,
              })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const after = await waitForGhCalls(ctx, "pr list", before + 1);
            check(
              after > before,
              `The failing forge read did not run gh pr list (${before} -> ${after}).`,
            );
            check(
              (await rowsOf(page, `${REPO} pull requests`).count()) === 0,
              "The unavailable pull-request section still rendered rows.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C03-S02",
          "Show the per-project issue unavailable state",
          async ({ check }) => {
            const pullRegion = page.getByRole("region", {
              name: "Pull requests",
              exact: true,
            });
            await pullRegion
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await pullRegion.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            const before = ghCallCount(ctx, "issue list");
            await sidebarTool(page, "Issues").click();
            const region = page.getByRole("region", {
              name: "Issues",
              exact: true,
            });
            await region.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            const repo = page.getByRole("region", {
              name: `${REPO} issues`,
            });
            await repo
              .getByText("Issues are unavailable for this project.", {
                exact: true,
              })
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const after = await waitForGhCalls(ctx, "issue list", before + 1);
            check(
              after > before,
              `The failing forge read did not run gh issue list (${before} -> ${after}).`,
            );
            check(
              (await rowsOf(page, `${REPO} issues`).count()) === 0,
              "The unavailable issue section still rendered rows.",
            );
          },
          { page },
        );

        await ctx.step(
          "S12-C03-S03",
          "Restore the forge and confirm the rows return",
          async ({ check }) => {
            const issueRegion = page.getByRole("region", {
              name: "Issues",
              exact: true,
            });
            await issueRegion
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await issueRegion.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
            providers.setGhMode("ok");
            check(
              providers.getState().ghMode === "ok",
              "The provider shim was not restored to ok mode.",
            );
            await sidebarTool(page, "Pull requests").click();
            const region = page.getByRole("region", {
              name: "Pull requests",
              exact: true,
            });
            await region.waitFor({
              state: "visible",
              timeout: DEFAULT_TIMEOUT,
            });
            await region
              .getByRole("button", { name: "Sync", exact: true })
              .click();
            await waitForRows(page, `${REPO} pull requests`, 2);
            check(
              (await rowsOf(page, `${REPO} pull requests`).count()) === 2,
              "Restoring the forge did not bring the pull-request rows back.",
            );
            await region
              .getByRole("button", { name: "Back", exact: true })
              .click();
            await region.waitFor({
              state: "hidden",
              timeout: DEFAULT_TIMEOUT,
            });
          },
          { page },
        );
      },
    }),
    defineCase({
      id: "S12-C04",
      title: "Forge links open in the built-in browser",
      tags: ["forge", "browser"],
      async run(ctx) {
        const page = await ensureBaseline(ctx);
        const projectId = await projectIdByName(page, REPO);
        const providers = ctx.sandbox.providers;
        providers.setGhMode("ok");
        const local = await startForgeLinkServer();
        providers.setState({ ghBaseUrl: local.origin });
        let spaceId = "";
        let createdSpace = false;

        try {
          await ctx.step(
            "S12-C04-S01",
            "Pull-request links open the built-in browser at the local URL",
            async ({ check }) => {
              const ensured = await ensureProjectBrowserSpace(page, projectId);
              spaceId = ensured.space.space_id;
              createdSpace = ensured.created;
              await allowLocalOrigin(page, spaceId, local);

              await sidebarTool(page, "Pull requests").click();
              const region = page.getByRole("region", {
                name: "Pull requests",
                exact: true,
              });
              await region.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const repo = page.getByRole("region", {
                name: `${REPO} pull requests`,
              });
              await repo.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await waitForRows(page, `${REPO} pull requests`, 2);

              const workbenchUrl = page.url();
              const pagesBefore = page.context().pages().length;
              const link = repo.getByRole("link").first();
              await link.click();

              const panel = page.locator('section[aria-label="Browser panel"]');
              await panel.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const session = await waitForSpaceSession(
                page,
                spaceId,
                (item) =>
                  item.url === `${local.origin}/braid-e2e/e2e-repo/pull/42` &&
                  item.title === "Forge Link In Built-in Browser",
                "The pull-request link did not navigate the built-in browser.",
              );
              check(
                session.url === `${local.origin}/braid-e2e/e2e-repo/pull/42`,
                `The pull-request link opened ${session.url} instead of ${local.origin}/braid-e2e/e2e-repo/pull/42.`,
              );
              check(
                page.url() === workbenchUrl,
                "Clicking a pull-request link navigated the workbench page away.",
              );
              check(
                page.context().pages().length === pagesBefore,
                "Clicking a pull-request link opened an extra Playwright page.",
              );
            },
            { page },
          );

          await ctx.step(
            "S12-C04-S02",
            "Issue links open the built-in browser at the local URL",
            async ({ check }) => {
              await sidebarTool(page, "Issues").click();
              const region = page.getByRole("region", {
                name: "Issues",
                exact: true,
              });
              await region.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const repo = page.getByRole("region", {
                name: `${REPO} issues`,
              });
              await repo.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await waitForRows(page, `${REPO} issues`, 2);

              const workbenchUrl = page.url();
              const pagesBefore = page.context().pages().length;
              const link = repo.getByRole("link").first();
              await link.click();

              const panel = page.locator('section[aria-label="Browser panel"]');
              await panel.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const session = await waitForSpaceSession(
                page,
                spaceId,
                (item) =>
                  item.url === `${local.origin}/braid-e2e/e2e-repo/issues/7` &&
                  item.title === "Issue Link In Built-in Browser",
                "The issue link did not navigate the built-in browser.",
              );
              check(
                session.url === `${local.origin}/braid-e2e/e2e-repo/issues/7`,
                `The issue link opened ${session.url} instead of ${local.origin}/braid-e2e/e2e-repo/issues/7.`,
              );
              check(
                page.url() === workbenchUrl,
                "Clicking an issue link navigated the workbench page away.",
              );
              check(
                page.context().pages().length === pagesBefore,
                "Clicking an issue link opened an extra Playwright page.",
              );
            },
            { page },
          );
        } finally {
          providers.setState({ ghBaseUrl: null });
          await local.close();
          if (createdSpace && spaceId) {
            await deleteBrowserSpace(page, spaceId);
          }
        }
      },
    }),
  ],
});
