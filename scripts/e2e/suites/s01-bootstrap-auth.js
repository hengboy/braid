// S01 — Bootstrap and auth.
//
// The embedded single-binary host is the only bootstrap surface here: an
// unauthenticated browser must receive the SPA (including the history
// fallback), pair through the dialog, keep the session in an HttpOnly
// SameSite=Strict cookie and never render a multi-host switcher or call the
// federation registry. Pairing flows are ported from the proven pure-browser
// profile in scripts/verify-browser-e2e.js; the logout/re-pair case uses the
// documented `POST /api/auth/logout` contract with a freshly minted code.

import {
  apiJson,
  assertNoBrowserToken,
  DEFAULT_TIMEOUT,
  pairThroughUi,
} from "../helpers.js";
import { defineCase, defineSuite } from "../suite-context.js";

const WORKBENCH_SEARCH = { name: "Search threads", exact: true };

/** Waits until the paired workbench shell is interactive. */
async function waitForWorkbenchShell(page) {
  await page
    .getByRole("button", WORKBENCH_SEARCH)
    .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
}

export default defineSuite({
  id: "S01",
  title: "Bootstrap and auth",
  description:
    "Embedded SPA bootstrap, pairing dialog, HttpOnly session cookie and the logged-out projection.",
  feature: "src/features/pairing",
  profile: "pure-browser",
  cases: [
    defineCase({
      id: "S01-C01",
      title: "Embedded SPA, pairing and the HttpOnly session cookie",
      tags: ["core", "auth"],
      async run(ctx) {
        const host = ctx.sandbox.primaryHost;
        const page = await ctx.newPage({ authenticated: false });
        const registryCalls = [];
        page.on("request", (request) => {
          const pathname = new URL(request.url()).pathname;
          if (pathname.startsWith("/api/hosts")) registryCalls.push(pathname);
        });

        await ctx.step(
          "S01-C01-S01",
          "The embedded host serves its SPA shell and history fallback",
          async ({ page: target, check }) => {
            const entry = await target.request.get(host.baseUrl);
            check(
              entry.status() === 200,
              `Embedded entry answered ${entry.status()} instead of 200.`,
            );
            check(
              (entry.headers()["content-type"] ?? "").startsWith("text/html"),
              "Embedded entry must be text/html.",
            );
            const fallback = await target.request.get(
              `${host.baseUrl}/projects/demo`,
            );
            check(
              fallback.status() === 200,
              `SPA fallback answered ${fallback.status()} instead of 200.`,
            );
            check(
              (fallback.headers()["content-type"] ?? "").startsWith(
                "text/html",
              ),
              "SPA fallback must be text/html.",
            );
            await target.goto(host.baseUrl, { waitUntil: "networkidle" });
            await target
              .locator("#root")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            await target
              .locator("#pairing-code")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
          },
          { page },
        );

        await ctx.step(
          "S01-C01-S02",
          "A wrong pairing code is rejected while the dialog stays open",
          async ({ page: target, check }) => {
            const input = target.locator("#pairing-code");
            await input.fill("WRONG-CODE-0000");
            await target
              .getByRole("button", { name: "Pair", exact: true })
              .click();
            const alert = target.getByRole("alert");
            await alert.waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            check(
              /pairing failed/i.test((await alert.textContent()) ?? ""),
              "A rejected code must explain the pairing failure.",
            );
            check(
              await input.isVisible(),
              "The pairing dialog must stay open after a rejected code.",
            );
            check(
              (await target.getByRole("button", WORKBENCH_SEARCH).count()) ===
                0,
              "A rejected code must not open the workbench.",
            );
          },
          { page },
        );

        await ctx.step(
          "S01-C01-S03",
          "The host pairing code installs an HttpOnly Strict session without browser tokens",
          async ({ page: target, check }) => {
            await pairThroughUi(target, host.pairingCode);
            const cookies = await target.context().cookies();
            const session = cookies.find(
              (cookie) => cookie.name === "braid_session",
            );
            check(Boolean(session), "Pairing must install braid_session.");
            check(session.httpOnly === true, "braid_session must be HttpOnly.");
            check(
              session.sameSite === "Strict",
              `braid_session must be SameSite=Strict, saw ${session.sameSite}.`,
            );
            ctx.state.tokens.set(host.name, session.value);
            await assertNoBrowserToken(target, check);
            check(
              (await target
                .locator('[data-testid="host-switcher"]')
                .count()) === 0,
              "A same-origin browser must not render the multi-host switcher.",
            );
            check(
              (await target.locator('[aria-label^="Switch host:"]').count()) ===
                0,
              "A same-origin browser must not render a switch-host control.",
            );
            check(
              registryCalls.length === 0,
              `Browser mode called the federation registry: ${registryCalls.join(", ")}`,
            );
            await waitForWorkbenchShell(target);
          },
          { page },
        );

        await ctx.step(
          "S01-C01-S04",
          "A reload keeps the paired workbench and its single host identity",
          async ({ page: target, check }) => {
            await target.reload({ waitUntil: "networkidle" });
            await waitForWorkbenchShell(target);
            check(
              (await target.locator("#pairing-code").count()) === 0,
              "Reload reopened the pairing dialog.",
            );
            check(
              (await target.locator('aside[aria-label="Projects"]').count()) ===
                1,
              "Reload must keep the paired workbench sidebar.",
            );
            check(
              (await target
                .locator('[data-testid="host-readiness-dot"]')
                .count()) === 1,
              "The paired browser host must render exactly one readiness dot.",
            );
            check(
              registryCalls.length === 0,
              `Reload called the federation registry: ${registryCalls.join(", ")}`,
            );
          },
          { page },
        );
      },
    }),

    defineCase({
      id: "S01-C02",
      title: "Unauthenticated projections and the SPA deep link",
      tags: ["auth"],
      async run(ctx) {
        const host = ctx.sandbox.primaryHost;
        const page = await ctx.newPage({ authenticated: false });

        await ctx.step(
          "S01-C02-S01",
          "The API refuses an unauthenticated projection while the shell still loads",
          async ({ page: target, check }) => {
            await target.goto(host.baseUrl, { waitUntil: "networkidle" });
            await target
              .locator("#pairing-code")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const refused = await target.request.get(
              `${host.baseUrl}/api/projects`,
            );
            check(
              refused.status() === 401,
              `An unauthenticated /api/projects answered ${refused.status()} instead of 401.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S01-C02-S02",
          "Pairing keeps the credential out of document.cookie",
          async ({ page: target, check }) => {
            const code = ctx.sandbox.mintPairingCode();
            await pairThroughUi(target, code);
            await waitForWorkbenchShell(target);
            const cookieVisible = await target.evaluate(() =>
              document.cookie.includes("braid_session"),
            );
            check(
              cookieVisible === false,
              "The HttpOnly session cookie must not be readable from document.cookie.",
            );
            const projects = await apiJson(target, "/api/projects");
            const list = Array.isArray(projects) ? projects : projects.projects;
            check(
              Array.isArray(list),
              "An authenticated /api/projects must list projects.",
            );
          },
          { page },
        );

        await ctx.step(
          "S01-C02-S03",
          "A history deep link boots the paired shell instead of a 404",
          async ({ page: target, check }) => {
            await target.goto(`${host.baseUrl}/projects/e2e-repo`, {
              waitUntil: "networkidle",
            });
            await waitForWorkbenchShell(target);
            check(
              new URL(target.url()).pathname === "/projects/e2e-repo",
              `The deep link did not stay on its path: ${target.url()}`,
            );
            check(
              (await target.locator("#pairing-code").count()) === 0,
              "A deep link must not reopen the pairing dialog.",
            );
            check(
              (await target.locator('aside[aria-label="Projects"]').count()) ===
                1,
              "A deep link must render the projects sidebar.",
            );
          },
          { page },
        );
      },
    }),

    defineCase({
      id: "S01-C03",
      title: "Logout revokes the session and re-pairing restores it",
      tags: ["auth"],
      async run(ctx) {
        const host = ctx.sandbox.primaryHost;
        // This case pairs its own device so revoking it never touches the
        // token the other suites reuse.
        const page = await ctx.newPage({ authenticated: false });

        await ctx.step(
          "S01-C03-S01",
          "A freshly paired browser reaches the workbench projection",
          async ({ page: target, check }) => {
            const code = ctx.sandbox.mintPairingCode();
            await target.goto(host.baseUrl, { waitUntil: "networkidle" });
            await pairThroughUi(target, code);
            await waitForWorkbenchShell(target);
            const cookies = await target.context().cookies();
            const session = cookies.find(
              (cookie) => cookie.name === "braid_session",
            );
            check(
              session?.httpOnly === true,
              "Pairing must set an HttpOnly braid_session cookie.",
            );
            const projects = await apiJson(target, "/api/projects");
            const list = Array.isArray(projects) ? projects : projects.projects;
            check(
              Array.isArray(list),
              "A paired session must reach /api/projects.",
            );
          },
          { page },
        );

        await ctx.step(
          "S01-C03-S02",
          "Logout ends the session and the old projection is refused",
          async ({ page: target, check }) => {
            const logout = await target.evaluate(async () => {
              const response = await fetch("/api/auth/logout", {
                method: "POST",
                credentials: "same-origin",
              });
              return { ok: response.ok, status: response.status };
            });
            check(logout.ok, `Logout answered HTTP ${logout.status}.`);
            await target.reload({ waitUntil: "networkidle" });
            await target
              .locator("#pairing-code")
              .waitFor({ state: "visible", timeout: DEFAULT_TIMEOUT });
            const refused = await target.request.get(
              `${host.baseUrl}/api/projects`,
            );
            check(
              refused.status() === 401,
              `A logged-out projection answered ${refused.status()} instead of 401.`,
            );
          },
          { page },
        );

        await ctx.step(
          "S01-C03-S03",
          "Re-pairing with a new host code restores the workbench",
          async ({ page: target, check }) => {
            const code = ctx.sandbox.mintPairingCode();
            await pairThroughUi(target, code);
            await waitForWorkbenchShell(target);
            check(
              (await target.locator("#pairing-code").count()) === 0,
              "Re-pairing must dismiss the pairing dialog.",
            );
            const projects = await apiJson(target, "/api/projects");
            const list = Array.isArray(projects) ? projects : projects.projects;
            check(
              Array.isArray(list),
              "A re-paired session must reach /api/projects.",
            );
          },
          { page },
        );
      },
    }),
  ],
});
