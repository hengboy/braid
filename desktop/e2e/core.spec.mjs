import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import {
  chooseProjectInPicker,
  newThreadButton,
  selectCodexModel,
  submitViaForm,
  waitForThreadIdle,
  waitForWorkbench,
  waitHello,
} from "../../scripts/e2e/helpers.js";
import {
  closeElectron,
  createSandbox,
  launchElectron,
} from "./harness.mjs";

function addCheck(checks, name, condition, detail = "") {
  checks.push({ name, ok: Boolean(condition), detail });
  if (!condition) {
    throw new Error(`${name}${detail ? `: ${detail}` : ""}`);
  }
}

async function dismissAgentSetup(page) {
  const setup = page.locator('[data-testid="agent-setup-page"]');
  await setup.waitFor({ state: "visible", timeout: 2_000 }).catch(() => undefined);
  if (!(await setup.isVisible().catch(() => false))) {
    return;
  }
  const skip = setup.getByRole("button", {
    name: "Start without an agent",
    exact: true,
  });
  if (await skip.isVisible().catch(() => false)) {
    await skip.click();
    await page
      .getByRole("button", { name: "Enter without an agent", exact: true })
      .click();
  } else {
    await setup.locator("footer button").last().click();
  }
  await setup.waitFor({ state: "hidden", timeout: 15_000 });
}

function filesContaining(root, needle) {
  const hits = [];
  const stack = [root];
  while (stack.length > 0) {
    const dir = stack.pop();
    let entries;
    try {
      entries = readdirSync(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        stack.push(full);
      } else if (entry.isFile()) {
        try {
          const stat = statSync(full);
          if (stat.size > 8 * 1024 * 1024) continue;
          if (readFileSync(full, "utf8").includes(needle)) {
            hits.push(full);
          }
        } catch {
          // Binary or unreadable files are not credential stores here.
        }
      }
    }
  }
  return hits;
}

async function endpointOf(page) {
  return page.evaluate(() => window.braidDesktop.getLocalHostEndpoint());
}

async function rendererApi(page, method, urlPath, body) {
  const endpoint = await endpointOf(page);
  return page.evaluate(
    async ({ method: verb, url, payload, endpoint: ep }) => {
      const response = await fetch(`${ep.http_url}${url}`, {
        method: verb,
        headers: {
          authorization: `Bearer ${ep.session_token}`,
          ...(payload === undefined
            ? {}
            : { "content-type": "application/json" }),
        },
        body: payload === undefined ? undefined : JSON.stringify(payload),
      });
      const text = await response.text();
      if (!response.ok) {
        throw new Error(`${verb} ${url} HTTP ${response.status}: ${text}`);
      }
      return text ? JSON.parse(text) : null;
    },
    { method, url: urlPath, payload: body, endpoint },
  );
}

async function registerProject(page, name, rootPath) {
  await page.getByRole("button", { name: "Add project", exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Add project" });
  await dialog.waitFor({ state: "visible", timeout: 15_000 });
  const newProject = dialog.getByRole("option", {
    name: "New project",
    exact: true,
  });
  if (await newProject.isVisible().catch(() => false)) {
    await newProject.click();
  }
  await dialog
    .getByRole("button", { name: "Add existing project", exact: true })
    .click();
  await dialog.locator("#add-project-path").fill(rootPath);
  await dialog
    .getByRole("button", { name: "Create project", exact: true })
    .click();
  await dialog.waitFor({ state: "hidden", timeout: 15_000 });
}

export async function run({ appMain, sidecar, electronBinary, keepEnv, reportDir }) {
  const checks = [];
  const sandbox = await createSandbox({ keepEnv });
  let app;
  let page;
  try {
    const launched = await launchElectron(sandbox, {
      appMain,
      sidecar,
      electronBinary,
    });
    app = launched.app;
    page = launched.page;
    await waitForWorkbench(page);
    await dismissAgentSetup(page);

    addCheck(
      checks,
      "workbench loads from app://braid",
      page.url().startsWith("app://braid/"),
      page.url(),
    );
    const title = await page.title();
    addCheck(checks, "window title is Braid", title === "Braid", title);

    const bridgeShape = await page.evaluate(() => {
      const bridge = window.braidDesktop;
      const forbiddenGlobals = {
        require: typeof window.require,
        process: typeof window.process,
        module: typeof window.module,
      };
      return {
        hasBridge: Boolean(bridge),
        methods: bridge ? Object.keys(bridge).sort() : [],
        forbiddenGlobals,
      };
    });
    addCheck(checks, "preload exposes braidDesktop", bridgeShape.hasBridge);
    for (const required of [
      "getLocalHostEndpoint",
      "pickDirectory",
      "pickExternalPath",
      "saveTextFile",
      "openInExternalEditor",
      "revealInFileManager",
      "openExternalUrl",
      "windowControl",
      "getMainWindowBounds",
      "logWebview",
      "updateTrayBadge",
      "updateTrayMenu",
      "onTrayAction",
      "showApprovalPopover",
      "hideApprovalPopover",
      "holdApprovalPopover",
      "getApprovalPopoverState",
      "resizeApprovalPopover",
      "openApprovalPopoverEntry",
      "onApprovalOpen",
      "getDesktopEnvironment",
      "checkAppUpdate",
      "downloadAndInstallAppUpdate",
      "relaunchApp",
      "getNotificationPreferences",
      "setNotificationPreferences",
    ]) {
      addCheck(
        checks,
        `bridge method ${required}`,
        bridgeShape.methods.includes(required),
      );
    }
    addCheck(
      checks,
      "renderer has no Node globals",
      bridgeShape.forbiddenGlobals.require === "undefined" &&
        bridgeShape.forbiddenGlobals.process === "undefined" &&
        bridgeShape.forbiddenGlobals.module === "undefined",
      JSON.stringify(bridgeShape.forbiddenGlobals),
    );

    const csp = await page.evaluate(async () => {
      const response = await fetch(location.href);
      return response.headers.get("content-security-policy") ?? "";
    });
    addCheck(
      checks,
      "protocol response carries strict CSP",
      csp.includes("default-src 'self'") &&
        csp.includes("script-src 'self'") &&
        csp.includes("object-src 'none'") &&
        !csp.includes("ipc:") &&
        !csp.includes("unsafe-eval"),
      csp,
    );

    const endpoint = await endpointOf(page);
    addCheck(
      checks,
      "handshake endpoint has ephemeral 64-hex token",
      /^[0-9a-f]{64}$/.test(endpoint.session_token),
      endpoint.session_token.length,
    );
    addCheck(
      checks,
      "handshake endpoint is loopback with separate relay",
      endpoint.http_url.startsWith("http://127.0.0.1:") &&
        endpoint.ws_url.startsWith("ws://127.0.0.1:") &&
        endpoint.proxy_url.startsWith("http://127.0.0.1:") &&
        endpoint.proxy_url !== endpoint.http_url,
      JSON.stringify({ http: endpoint.http_url, proxy: endpoint.proxy_url }),
    );
    const health = await rendererApi(page, "GET", "/api/health");
    addCheck(
      checks,
      "authenticated local host health succeeds from app origin",
      health?.host_id === endpoint.host_id,
      JSON.stringify(health),
    );
    const tokenHits = filesContaining(sandbox.home, endpoint.session_token);
    addCheck(
      checks,
      "session token never reaches disk",
      tokenHits.length === 0,
      tokenHits.join(", "),
    );

    await registerProject(page, "e2e-repo", sandbox.repoRoot);
    const projectsResponse = await rendererApi(page, "GET", "/api/projects");
    const projectList = Array.isArray(projectsResponse)
      ? projectsResponse
      : projectsResponse.projects;
    const project = projectList.find((item) => item.name === "e2e-repo");
    addCheck(checks, "project registration reaches local host", Boolean(project));

    await newThreadButton(page).click();
    const picker = page.getByRole("dialog", { name: "Choose project" });
    if (await picker.isVisible().catch(() => false)) {
      await chooseProjectInPicker(page, "e2e-repo");
    }
    const textbox = page.getByRole("textbox", { name: "Message" });
    await textbox.waitFor({ state: "visible", timeout: 15_000 });
    await selectCodexModel(page);
    await submitViaForm(page, "electron core round trip");
    await waitHello(page, 1, 60_000);
    await waitForThreadIdle(page, 60_000);
    const threads = await rendererApi(
      page,
      "GET",
      `/api/projects/${project.project_id}/threads`,
    );
    const threadRows = Array.isArray(threads) ? threads : threads.threads;
    addCheck(
      checks,
      "one local conversation completes in the workbench",
      Array.isArray(threadRows) && threadRows.length >= 1,
      JSON.stringify(threadRows?.length ?? threads),
    );

    const environment = await page.evaluate(() =>
      window.braidDesktop.getDesktopEnvironment(),
    );
    addCheck(
      checks,
      "desktop environment reports native os/arch",
      environment.os ===
        (process.platform === "darwin"
          ? "macos"
          : process.platform === "win32"
            ? "windows"
            : "linux") &&
        typeof environment.arch === "string" &&
        typeof environment.apple_silicon === "boolean",
      JSON.stringify(environment),
    );
    const bounds = await page.evaluate(() =>
      window.braidDesktop.getMainWindowBounds(),
    );
    addCheck(
      checks,
      "main window bounds are non-empty logical DIP",
      bounds.width >= 1200 && bounds.height >= 800,
      JSON.stringify(bounds),
    );

    await page.evaluate(() => window.braidDesktop.windowControl("close"));
    await page.waitForFunction(
      () => document.documentElement.dataset.windowVisible === "false",
      undefined,
      { timeout: 10_000 },
    );
    const hiddenState = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows().find((item) => item.isVisible() === false);
      return BrowserWindow.getAllWindows().map((item) => ({
        visible: item.isVisible(),
        url: item.webContents.getURL(),
      }));
    });
    addCheck(
      checks,
      "closing the window hides instead of quitting",
      hiddenState.some((item) => item.visible === false) &&
        hiddenState.some((item) => item.visible === false && item.url !== ""),
      JSON.stringify(hiddenState),
    );
    await app.evaluate(({ app: electronApp }) => {
      electronApp.emit("activate");
    });
    await page.waitForFunction(
      () => document.documentElement.dataset.windowVisible !== "false",
      undefined,
      { timeout: 10_000 },
    );
    const visibleAgain = await app.evaluate(({ BrowserWindow }) =>
      BrowserWindow.getAllWindows().map((item) => ({
        visible: item.isVisible(),
        url: item.webContents.getURL(),
      })),
    );
    addCheck(
      checks,
      "activate restores hidden main window and visibility",
      visibleAgain.some(
        (item) => item.visible === true && item.url.startsWith("app://braid/"),
      ),
      JSON.stringify(visibleAgain),
    );

    const clipboardResult = await page.evaluate(async () => {
      try {
        await navigator.clipboard.writeText("braid-electron-clipboard");
        return "ok";
      } catch (error) {
        return String(error);
      }
    });
    const clipboardText = await app.evaluate(({ clipboard }) =>
      clipboard.readText(),
    );
    addCheck(
      checks,
      "clipboard-sanitized-write permission is granted to app origin",
      clipboardResult === "ok" && clipboardText === "braid-electron-clipboard",
      `${clipboardResult} / ${clipboardText}`,
    );

    addCheck(
      checks,
      "no renderer page errors",
      launched.pageErrors.length === 0,
      launched.pageErrors.join(" | "),
    );
  } finally {
    await closeElectron(app);
    await sandbox.cleanup();
  }
  return checks;
}
