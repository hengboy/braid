import { createServer } from "node:http";

import {
  DEFAULT_TIMEOUT,
  ensureBaseline,
  ensureDraft,
  LONG_TIMEOUT,
  projectIdByName,
  waitForWorkbench,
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

/** The official-plan quota section inside the Usage page. */
function quotaSection(page) {
  return page.getByRole("region", {
    name: "Official plan quotas",
    exact: true,
  });
}

/** One provider card inside the official-plan quota section. */
function quotaCard(section, displayName) {
  return section.locator(`article[aria-label=${JSON.stringify(displayName)}]`);
}

/** All quota windows of one provider snapshot across its groups. */
function snapshotWindows(snapshot) {
  return (snapshot?.groups ?? []).flatMap((group) => group.windows ?? []);
}

/** Rounded remaining percentages of one snapshot in group order. */
function remainingPercents(snapshot) {
  return snapshotWindows(snapshot).map((window) =>
    Math.round(window.remaining_percent),
  );
}

/** Rounded used percentages of one snapshot in group order. */
function usedPercents(snapshot) {
  return snapshotWindows(snapshot).map((window) =>
    Math.round(window.used_percent),
  );
}

/** Polls one locator's text content until its predicate holds. */
async function waitForTextContent(
  locator,
  predicate,
  label,
  timeout = DEFAULT_TIMEOUT,
) {
  const deadline = Date.now() + timeout;
  let last = "";
  while (Date.now() < deadline) {
    last = (await locator.textContent().catch(() => "")) ?? "";
    if (predicate(last)) return last;
    await delay(100);
  }
  throw new Error(
    `${label}: last text was ${JSON.stringify(last.slice(0, 400))}`,
  );
}

/** Polls GET /api/provider-quotas until the supported providers are ready. */
async function waitForQuotaSnapshots(page, timeout = LONG_TIMEOUT) {
  const deadline = Date.now() + timeout;
  let last = null;
  while (Date.now() < deadline) {
    const response = await apiRequest(page, "GET", "/api/provider-quotas");
    if (response.ok && response.data) {
      last = response.data;
      const byId = new Map(
        (response.data.snapshots ?? []).map((snapshot) => [
          snapshot.provider_id,
          snapshot,
        ]),
      );
      const ready = ["claude", "codex", "antigravity"].every(
        (id) => byId.get(id)?.status === "ready",
      );
      const unsupported = byId.get("opencode")?.status === "unsupported";
      if (ready && unsupported) return { data: response.data, byId };
    }
    await delay(250);
  }
  throw new Error(
    `Provider quotas never became ready with an unsupported OpenCode state: ${JSON.stringify(last)}`,
  );
}

/** Waits until a refresh button leaves its disabled cooldown state. */
async function waitForEnabled(button, timeout) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    if (!(await button.isDisabled().catch(() => true))) return true;
    await delay(200);
  }
  return false;
}

/** Timestamp field used to tell two quota reads apart. */
function snapshotTimestamp(snapshot) {
  return snapshot?.updated_at ?? snapshot?.last_attempt_at ?? null;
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
              nodes.map((node) =>
                (node.getAttribute("aria-label") ?? "").replace(
                  / \(\d+ unread\)$/,
                  "",
                ),
              ),
            );
            check(
              labels.join("|") ===
                "Worktrees|Pull requests|Issues|Usage|Notifications|Updates|Settings",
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
                  name: "Check for updates",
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
    defineCase({
      id: "S12-C05",
      title: "Official plan quotas in Usage and the composer model picker",
      tags: ["quota"],
      timeout: 300_000,
      async run(ctx) {
        const home = ctx.sandbox.createHome("s12-quota");
        const host = await ctx.sandbox.startHost({
          name: "s12-quota",
          hostHome: home,
          args: [
            "serve",
            "--bind",
            ctx.sandbox.nextBindPort(),
            "--pair",
            "--local-embedded",
          ],
        });
        await host.ready();
        const page = await ctx.newPage({ host });
        let quota = null;
        try {
          await page.goto(host.baseUrl, { waitUntil: "networkidle" });
          await waitForWorkbench(page);

          await ctx.step(
            "S12-C05-S01",
            "Render the official plan quota cards from local CLI probes",
            async ({ check }) => {
              await sidebarTool(page, "Usage").click();
              const usage = page.getByRole("region", {
                name: "Usage",
                exact: true,
              });
              await usage.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const section = quotaSection(page);
              await section.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              check(
                await section
                  .getByRole("heading", {
                    name: "Official plan quotas",
                    exact: true,
                  })
                  .isVisible(),
                "The Usage page is missing the Official plan quotas heading.",
              );

              const loaded = await waitForQuotaSnapshots(page);
              quota = loaded.data;
              const claude = loaded.byId.get("claude");
              const codex = loaded.byId.get("codex");
              const antigravity = loaded.byId.get("antigravity");
              const opencode = loaded.byId.get("opencode");
              check(
                claude?.status === "ready" &&
                  codex?.status === "ready" &&
                  antigravity?.status === "ready",
                `Supported providers were not ready: claude=${claude?.status}, codex=${codex?.status}, antigravity=${antigravity?.status}`,
              );
              check(
                opencode?.status === "unsupported",
                `OpenCode status was ${opencode?.status} instead of unsupported.`,
              );

              check(
                remainingPercents(claude).join(",") === "59,38" &&
                  usedPercents(claude).join(",") === "41,62",
                `Claude quota windows do not match the fixture: remaining=${remainingPercents(claude)}, used=${usedPercents(claude)}`,
              );
              check(
                remainingPercents(codex).join(",") === "84,78" &&
                  usedPercents(codex).join(",") === "16,22",
                `Codex quota windows do not match the fixture: remaining=${remainingPercents(codex)}, used=${usedPercents(codex)}`,
              );
              check(codex?.plan === "plus", `Codex plan was ${codex?.plan}.`);
              check(
                remainingPercents(antigravity).join(",") === "86,64,97,100",
                `Antigravity quota windows do not match the fixture: remaining=${remainingPercents(antigravity)}`,
              );
              check(
                (antigravity?.groups ?? [])
                  .map((group) => group.name)
                  .join("|") === "Gemini Models|Claude and GPT models",
                `Antigravity groups were ${JSON.stringify((antigravity?.groups ?? []).map((group) => group.name))}.`,
              );

              check(
                (await section.locator("article").count()) === 4,
                `The quota section rendered ${await section.locator("article").count()} cards instead of four.`,
              );
              const claudeCard = quotaCard(section, "Claude Code");
              const codexCard = quotaCard(section, "Codex");
              const antigravityCard = quotaCard(section, "Antigravity");
              for (const card of [claudeCard, codexCard, antigravityCard]) {
                await card.waitFor({
                  state: "visible",
                  timeout: LONG_TIMEOUT,
                });
              }

              const claudeText = await waitForTextContent(
                claudeCard,
                (text) =>
                  [
                    "Remaining 59%",
                    "Remaining 38%",
                    "Used 41%",
                    "Used 62%",
                  ].every((needle) => text.includes(needle)) &&
                  text.includes("Resets 5pm") &&
                  text.includes("Resets Dec 28"),
                "Claude Code quota card",
                LONG_TIMEOUT,
              );
              check(
                claudeText.includes("Remaining 59%") &&
                  claudeText.includes("Remaining 38%"),
                "The Claude card did not show both remaining percentages.",
              );
              const codexText = await waitForTextContent(
                codexCard,
                (text) =>
                  [
                    "Remaining 84%",
                    "Remaining 78%",
                    "Used 16%",
                    "Used 22%",
                  ].every((needle) => text.includes(needle)) &&
                  text.includes("Plus"),
                "Codex quota card",
                LONG_TIMEOUT,
              );
              check(
                codexText.includes("Remaining 84%") &&
                  codexText.includes("Remaining 78%"),
                "The Codex card did not show both remaining percentages.",
              );
              const antigravityText = await waitForTextContent(
                antigravityCard,
                (text) =>
                  [
                    "Gemini Models",
                    "Claude and GPT models",
                    "Remaining 86%",
                    "Remaining 64%",
                    "Remaining 97%",
                    "Remaining 100%",
                  ].every((needle) => text.includes(needle)),
                "Antigravity quota card",
                LONG_TIMEOUT,
              );
              check(
                antigravityText.includes("Gemini Models") &&
                  antigravityText.includes("Claude and GPT models"),
                "The Antigravity card did not render both model groups.",
              );
              check(
                (await antigravityCard
                  .locator('ul[aria-label="Gemini Models"]')
                  .count()) === 1 &&
                  (await antigravityCard
                    .locator('ul[aria-label="Claude and GPT models"]')
                    .count()) === 1,
                "The Antigravity card did not label its two quota groups.",
              );
            },
            { page },
          );

          await ctx.step(
            "S12-C05-S02",
            "Show the unsupported OpenCode reason with no login or install actions",
            async ({ check }) => {
              const section = quotaSection(page);
              const opencodeCard = quotaCard(section, "OpenCode");
              await opencodeCard.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const opencode = quota?.snapshots?.find(
                (snapshot) => snapshot.provider_id === "opencode",
              );
              check(
                opencode?.status === "unsupported",
                `OpenCode snapshot status was ${opencode?.status}.`,
              );
              const reasonText = [opencode?.message, opencode?.hint].filter(
                (value) => typeof value === "string" && value.trim().length > 0,
              );
              check(
                reasonText.length > 0,
                "The unsupported OpenCode snapshot carried no reason text.",
              );
              const opencodeText = await waitForTextContent(
                opencodeCard,
                (text) =>
                  /No official plan quota/i.test(text) &&
                  /does not expose an official plan quota/i.test(text),
                "OpenCode quota card",
                LONG_TIMEOUT,
              );
              check(
                /No official plan quota/i.test(opencodeText),
                "The OpenCode card did not explain that no official plan quota exists.",
              );
              check(
                !/Check OpenCode API\/Zen billing separately/i.test(
                  opencodeText,
                ),
                "The OpenCode card leaked the raw backend hint outside the details dialog.",
              );
              check(
                (await opencodeCard
                  .getByRole("button", { name: /refresh|retry/i })
                  .count()) === 0,
                "The unsupported OpenCode card rendered a refresh action.",
              );
              const viewNote = opencodeCard.getByRole("button", {
                name: /View note/i,
              });
              await viewNote.click();
              const detailDialog = page.getByRole("dialog", {
                name: /OpenCode · Quota read details/i,
              });
              await detailDialog.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const detailText = (
                (await detailDialog.textContent()) ?? ""
              ).trim();
              check(
                detailText.includes("Source command / RPC") &&
                  detailText.includes("Field notes") &&
                  detailText.includes("Read-only · no credentials") &&
                  detailText.includes("No raw output") &&
                  reasonText.every((needle) => detailText.includes(needle)),
                `The OpenCode details dialog missed fields or the backend reason: "${detailText.slice(0, 400)}".`,
              );
              check(
                (await detailDialog
                  .getByRole("button", { name: /Close and retry/i })
                  .count()) === 0,
                "The unsupported details dialog offered a retry action.",
              );
              await detailDialog
                .getByRole("button", { name: "Close", exact: true })
                .click();
              await detailDialog.waitFor({
                state: "hidden",
                timeout: DEFAULT_TIMEOUT,
              });
              const actionNames = await section
                .locator("button, a")
                .evaluateAll((nodes) =>
                  nodes
                    .map((node) =>
                      (
                        node.getAttribute("aria-label") ??
                        node.textContent ??
                        ""
                      ).trim(),
                    )
                    .filter(Boolean),
                );
              check(
                !actionNames.some((name) =>
                  /sign\s*in|log\s*in|login|install|authenticate/i.test(name),
                ),
                `Official plan quotas rendered login/install actions: ${JSON.stringify(actionNames)}`,
              );
            },
            { page },
          );

          await ctx.step(
            "S12-C05-S03",
            "Refresh all bypasses cache immediately without a cooldown",
            async ({ check }) => {
              const section = quotaSection(page);
              const refreshAll = section
                .locator("xpath=./div[1]//button")
                .first();
              await refreshAll.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const beforeResponse = await apiRequest(
                page,
                "GET",
                "/api/provider-quotas",
              );
              check(
                beforeResponse.ok && beforeResponse.data,
                `GET /api/provider-quotas failed before refresh: HTTP ${beforeResponse.status} ${beforeResponse.text}`,
              );
              const before = beforeResponse.data;
              const beforeById = new Map(
                (before.snapshots ?? []).map((snapshot) => [
                  snapshot.provider_id,
                  snapshot,
                ]),
              );
              const enabled = await waitForEnabled(refreshAll, 5_000);
              check(
                enabled,
                "The Refresh all button was disabled before any refresh.",
              );
              const enabledLabel = (
                (await refreshAll.textContent()) ?? ""
              ).trim();
              check(
                enabledLabel.includes("Refresh all"),
                `The enabled button was labeled "${enabledLabel}" instead of Refresh all.`,
              );

              const clickRefresh = async () => {
                const refreshResponsePromise = page.waitForResponse(
                  (response) =>
                    new URL(response.url()).pathname ===
                      "/api/provider-quotas/refresh" &&
                    response.request().method() === "POST",
                  { timeout: DEFAULT_TIMEOUT },
                );
                await refreshAll.click();
                const refreshResponse = await refreshResponsePromise;
                check(
                  refreshResponse.status() === 200,
                  `POST /api/provider-quotas/refresh answered HTTP ${refreshResponse.status()}.`,
                );
                return refreshResponse.json();
              };

              const refreshed = await clickRefresh();
              check(
                refreshed &&
                  Array.isArray(refreshed.snapshots) &&
                  refreshed.snapshots.length === 4,
                "The refresh response did not carry four snapshots.",
              );
              const changed = ["claude", "codex", "antigravity"].filter(
                (id) => {
                  const previous = beforeById.get(id);
                  const next = refreshed.snapshots.find(
                    (snapshot) => snapshot.provider_id === id,
                  );
                  return (
                    next &&
                    snapshotTimestamp(next) !== snapshotTimestamp(previous) &&
                    next.status === "ready"
                  );
                },
              );
              check(
                changed.length === 3,
                `Refresh all did not refresh every supported provider (changed: ${changed.join(",")}).`,
              );
              check(
                refreshed.generated_at !== before.generated_at,
                "Refresh all did not advance the response generated_at timestamp.",
              );

              const afterLabel = await waitForTextContent(
                refreshAll,
                (text) => /^Refresh all$/i.test(text.trim()),
                "Refresh all button label after refreshing",
                DEFAULT_TIMEOUT,
              );
              check(
                await waitForEnabled(refreshAll, DEFAULT_TIMEOUT),
                `Refresh all stayed disabled after refreshing: "${afterLabel}".`,
              );

              const refreshedAgain = await clickRefresh();
              const firstById = new Map(
                (refreshed.snapshots ?? []).map((snapshot) => [
                  snapshot.provider_id,
                  snapshot,
                ]),
              );
              const changedAgain = ["claude", "codex", "antigravity"].filter(
                (id) => {
                  const previous = firstById.get(id);
                  const next = refreshedAgain.snapshots?.find(
                    (snapshot) => snapshot.provider_id === id,
                  );
                  return (
                    next &&
                    snapshotTimestamp(next) !== snapshotTimestamp(previous) &&
                    next.status === "ready"
                  );
                },
              );
              check(
                changedAgain.length === 3,
                `A second immediate refresh did not bypass the cache (changed: ${changedAgain.join(",")}).`,
              );
              quota = refreshedAgain;
            },
            { page },
          );

          await ctx.step(
            "S12-C05-S04",
            "Composer model picker shows the compact Claude quota and footer controls",
            async ({ check }) => {
              const usage = page.getByRole("region", {
                name: "Usage",
                exact: true,
              });
              await usage
                .getByRole("button", { name: "Back", exact: true })
                .click();
              await usage.waitFor({
                state: "hidden",
                timeout: DEFAULT_TIMEOUT,
              });
              await ensureDraft(page);
              await page.locator("#composer-model").click();
              const agents = page.getByRole("listbox", {
                name: "Agents",
                exact: true,
              });
              await agents.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const footer = page.locator("[data-picker-quota-footer]");
              await footer.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const agentFooter = footer.locator("[data-picker-quota-agent]");
              const waitAgentFooter = async (name) => {
                await page.waitForFunction(
                  (label) =>
                    (
                      document.querySelector("[data-picker-quota-agent]")
                        ?.textContent ?? ""
                    ).includes(label),
                  name,
                  { timeout: LONG_TIMEOUT },
                );
                return agentFooter;
              };
              const claudeOption = agents
                .getByRole("option", { name: /^Claude Code/ })
                .first();
              await claudeOption.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await claudeOption.click();
              const claudeFooter = await waitAgentFooter("Claude Code");
              const claude = quota?.snapshots?.find(
                (snapshot) => snapshot.provider_id === "claude",
              );
              const windows = snapshotWindows(claude);
              const sessionWindow = windows.find(
                (window) => window.window_minutes === 300,
              );
              const weeklyWindow = windows.find(
                (window) => window.window_minutes === 10080,
              );
              check(
                sessionWindow && weeklyWindow,
                "The Claude snapshot lost its 5-hour or weekly window.",
              );
              const sessionRemaining = Math.round(
                sessionWindow.remaining_percent,
              );
              const weeklyRemaining = Math.round(
                weeklyWindow.remaining_percent,
              );
              const summary = claudeFooter.locator(
                '[data-picker-quota-summary="ready"]',
              );
              await summary.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const summaryText = ((await summary.textContent()) ?? "").trim();
              check(
                !summaryText.startsWith("Remaining ") &&
                  summaryText.includes("5h") &&
                  summaryText.includes(`${sessionRemaining}%`) &&
                  summaryText.includes("Weekly") &&
                  summaryText.includes(`${weeklyRemaining}%`),
                `The picker Claude quota line was not the concise 5h/Weekly summary: "${summaryText}".`,
              );
              check(
                (await footer.locator("[data-picker-quota-dot]").count()) >= 1,
                "The picker quota row did not render its status dot.",
              );

              const codexOption = agents
                .getByRole("option", { name: /^Codex/ })
                .first();
              await codexOption.click();
              const codexFooter = await waitAgentFooter("Codex");
              const codexText = (
                (await codexFooter.textContent()) ?? ""
              ).trim();
              check(
                codexText.includes("Plus"),
                `The Codex picker row did not show its plan label: "${codexText}".`,
              );

              const antigravityOption = agents
                .getByRole("option", { name: /^Antigravity/ })
                .first();
              await antigravityOption.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              await antigravityOption.click();
              const antigravityFooter = await waitAgentFooter("Antigravity");
              const antigravity = quota?.snapshots?.find(
                (snapshot) => snapshot.provider_id === "antigravity",
              );
              const antigravityGroups = antigravity?.groups ?? [];
              const geminiGroup = antigravityGroups.find(
                (group) =>
                  /gemini/i.test(group.name ?? "") ||
                  /gemini/i.test(group.id ?? ""),
              );
              const inlineWindows = snapshotWindows({
                groups: geminiGroup ? [geminiGroup] : antigravityGroups,
              });
              const inlineSession = inlineWindows.find(
                (window) => window.window_minutes === 300,
              );
              const inlineWeekly = inlineWindows.find(
                (window) => window.window_minutes === 10080,
              );
              check(
                inlineSession && inlineWeekly,
                "The Antigravity Gemini snapshot lost its 5-hour or weekly window.",
              );
              const inlineSummary = antigravityFooter.locator(
                '[data-picker-quota-summary="ready"]',
              );
              await inlineSummary.waitFor({
                state: "visible",
                timeout: LONG_TIMEOUT,
              });
              const inlineSummaryText = (
                (await inlineSummary.textContent()) ?? ""
              ).trim();
              check(
                inlineSummaryText.includes("5h") &&
                  inlineSummaryText.includes(
                    `${Math.round(inlineSession.remaining_percent)}%`,
                  ) &&
                  inlineSummaryText.includes("Weekly") &&
                  inlineSummaryText.includes(
                    `${Math.round(inlineWeekly.remaining_percent)}%`,
                  ) &&
                  !inlineSummaryText.includes("Claude"),
                `The Antigravity picker summary was not limited to the Gemini group: "${inlineSummaryText}".`,
              );
              const antigravityInfo = antigravityFooter.getByRole("button", {
                name: "More quota details",
              });
              await antigravityInfo.hover();
              const tooltip = page.locator("[data-picker-quota-tooltip]");
              await tooltip.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const tooltipText = ((await tooltip.textContent()) ?? "").trim();
              check(
                tooltipText.includes("5-hour window") &&
                  tooltipText.includes("Weekly window") &&
                  tooltipText.includes("Gemini Models") &&
                  tooltipText.includes("Claude and GPT models") &&
                  tooltipText.includes("Remaining 64%") &&
                  tooltipText.includes("Remaining 86%") &&
                  tooltipText.includes("Remaining 97%") &&
                  tooltipText.includes("Remaining 100%") &&
                  /Last updated/i.test(tooltipText),
                `The Antigravity quota tooltip missed groups, windows or freshness: "${tooltipText}".`,
              );
              await page.mouse.move(2, 2);

              const footerText = ((await footer.textContent()) ?? "").trim();
              check(
                footerText.includes(
                  "Reuses cache for 1 min · checks every 5 min while open",
                ),
                `The picker footer did not show the cache/auto-refresh note: "${footerText}".`,
              );
              const refresh = footer
                .getByRole("button", { name: /^Refresh quota$/ })
                .first();
              await refresh.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              const refreshLabel =
                (await refresh.getAttribute("aria-label")) ??
                (await refresh.getAttribute("title")) ??
                "";
              check(
                /^Refresh quota$/.test(refreshLabel.trim()) &&
                  !(await refresh.isDisabled()),
                `The picker footer refresh control was not an enabled Refresh quota button: "${refreshLabel}".`,
              );
              const pickerRefreshPromise = page.waitForResponse(
                (response) =>
                  new URL(response.url()).pathname ===
                    "/api/provider-quotas/refresh" &&
                  response.request().method() === "POST",
                { timeout: DEFAULT_TIMEOUT },
              );
              await refresh.click();
              const pickerRefresh = await pickerRefreshPromise;
              check(
                pickerRefresh.status() === 200,
                `Picker refresh answered HTTP ${pickerRefresh.status()}.`,
              );
              const fullUsage = footer
                .getByRole("button", { name: /^Full usage/ })
                .first();
              await fullUsage.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
              check(
                await fullUsage.isVisible(),
                "The picker footer is missing its Full usage control.",
              );
              await fullUsage.click();
              await usage.waitFor({
                state: "visible",
                timeout: DEFAULT_TIMEOUT,
              });
            },
            { page },
          );
        } finally {
          await host.stop();
        }
      },
    }),
  ],
});
