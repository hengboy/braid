import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { waitForWorkbench } from "../../scripts/e2e/helpers.js";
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

async function expectRejects(promise, needle) {
  try {
    await promise;
    return { rejected: false, message: "" };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return {
      rejected: needle ? message.includes(needle) : true,
      message,
    };
  }
}

export async function run({ appMain, sidecar, electronBinary, keepEnv }) {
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

    // Tray badge and menu commands cross IPC and update native OS surfaces.
    await page.evaluate(() => window.braidDesktop.updateTrayBadge(3));
    const badgeThree = await app.evaluate(({ app: electronApp }) =>
      typeof electronApp.getBadgeCount === "function"
        ? electronApp.getBadgeCount()
        : 0,
    );
    if (process.platform === "darwin") {
      addCheck(checks, "tray badge mirrors pending count on Dock", badgeThree === 3, String(badgeThree));
    } else {
      addCheck(checks, "tray badge command resolves", typeof badgeThree === "number");
    }
    await page.evaluate(() => window.braidDesktop.updateTrayBadge(null));
    const badgeCleared = await app.evaluate(({ app: electronApp }) =>
      typeof electronApp.getBadgeCount === "function"
        ? electronApp.getBadgeCount()
        : 0,
    );
    addCheck(checks, "absent badge clears Dock count", badgeCleared === 0, String(badgeCleared));

    await page.evaluate(() =>
      window.braidDesktop.updateTrayMenu({
        totalPendingApprovals: 2,
        hosts: [
          {
            hostId: "local-host",
            displayName: "Local Host",
            active: true,
            enabled: true,
            pendingApprovals: 2,
          },
        ],
        recentThreads: [
          {
            hostId: "local-host",
            projectId: "project-1",
            threadId: "thread-1",
            title: "Menu probe",
            projectName: "Braid",
          },
        ],
      }),
    );
    await page.evaluate(() =>
      window.braidDesktop.updateTrayMenu({
        totalPendingApprovals: 2,
        hosts: [
          {
            hostId: "local-host",
            displayName: "Local Host",
            active: true,
            enabled: true,
            pendingApprovals: 2,
          },
        ],
        recentThreads: [],
      }),
    );
    addCheck(checks, "tray menu commands succeed without error", true);

    const menu = await app.evaluate(({ Menu }) => {
      const applicationMenu = Menu.getApplicationMenu();
      if (!applicationMenu) return null;
      return applicationMenu.items.map((item) => ({
        label: item.label,
        submenu: item.submenu
          ? item.submenu.items.map((child) => ({
              label: child.label,
              role: child.role ?? null,
              accelerator: child.accelerator ?? null,
            }))
          : [],
      }));
    });
    if (process.platform === "darwin") {
      addCheck(
        checks,
        "macOS application menu has App/Edit/Window and no View",
        Array.isArray(menu) &&
          menu.map((item) => item.label).join(",").includes("Edit") &&
          menu.map((item) => item.label).join(",").includes("Window") &&
          !menu.some((item) => item.label === "View"),
        JSON.stringify(menu?.map((item) => item.label)),
      );
      const appMenu = menu?.find((item) => item.label === "Braid" || item.label === "Braid");
      const quitItem = appMenu?.submenu.find((item) => item.label === "Quit Braid");
      addCheck(
        checks,
        "macOS Quit is shell-routed CmdOrCtrl+Q",
        Boolean(quitItem) &&
          (quitItem.accelerator === "CmdOrCtrl+Q" ||
            quitItem.accelerator === "CommandOrControl+Q"),
        JSON.stringify(quitItem),
      );
    } else {
      addCheck(checks, "non-macOS has no menu bar", menu === null);
    }

    // Approval popover lifecycle: show -> state -> resize -> open entry -> destroy.
    await page.evaluate(() => {
      window.__approvalOpen = null;
      window.braidDesktop.onApprovalOpen((target) => {
        window.__approvalOpen = target;
      });
    });
    const popoverEntry = {
      hostId: "local-host",
      threadId: "thread-1",
      projectId: "project-1",
      hostName: "Local Host",
      title: "Auth refactor",
      detail: "shell: ls",
    };
    await page.evaluate(
      (entry) => window.braidDesktop.showApprovalPopover([entry]),
      popoverEntry,
    );
    let popoverWindow = null;
    for (let attempt = 0; attempt < 50; attempt += 1) {
      const windows = await app.evaluate(({ BrowserWindow }) =>
        BrowserWindow.getAllWindows().map((win) => ({
          url: win.webContents.getURL(),
          visible: win.isVisible(),
          focused: win.isFocused(),
          bounds: win.getBounds(),
          type: win.getType ? win.getType() : null,
        })),
      );
      popoverWindow = windows.find((win) =>
        win.url.includes("surface=approval-popover"),
      );
      if (popoverWindow?.visible === true) break;
      await delay(100);
    }
    addCheck(
      checks,
      "approval popover opens as a separate visible window",
      Boolean(popoverWindow) && popoverWindow.visible === true,
      JSON.stringify(popoverWindow),
    );
    const state = await page.evaluate(() =>
      window.braidDesktop.getApprovalPopoverState(),
    );
    addCheck(
      checks,
      "popover state returns bounded entry",
      state.length === 1 && state[0].threadId === "thread-1",
      JSON.stringify(state),
    );
    const beforeResize = popoverWindow.bounds;
    await page.evaluate(() =>
      window.braidDesktop.resizeApprovalPopover(180),
    );
    await delay(200);
    const resized = await app.evaluate(({ BrowserWindow }) => {
      const win = BrowserWindow.getAllWindows().find((item) =>
        item.webContents.getURL().includes("surface=approval-popover"),
      );
      return win ? win.getBounds() : null;
    });
    addCheck(
      checks,
      "popover resize keeps width and top-left anchor inside the height range",
      Boolean(resized) &&
        resized.width === 360 &&
        resized.height >= 72 &&
        resized.height <= 420 &&
        resized.x === beforeResize.x &&
        resized.y === beforeResize.y,
      JSON.stringify({ beforeResize, resized }),
    );
    await page.evaluate(async () => {
      await window.braidDesktop.holdApprovalPopover(true);
      await window.braidDesktop.holdApprovalPopover(false);
    });
    await page.evaluate(
      (target) => window.braidDesktop.openApprovalPopoverEntry(target),
      { hostId: "local-host", threadId: "thread-1", projectId: "project-1" },
    );
    await page.waitForFunction(
      () => window.__approvalOpen?.threadId === "thread-1",
      undefined,
      { timeout: 10_000 },
    );
    const forwarded = await page.evaluate(() => window.__approvalOpen);
    addCheck(
      checks,
      "choosing a popover row forwards the approval-open target",
      forwarded.hostId === "local-host" &&
        forwarded.threadId === "thread-1" &&
        forwarded.projectId === "project-1",
      JSON.stringify(forwarded),
    );
    await delay(300);
    const remainingPopover = await app.evaluate(({ BrowserWindow }) =>
      BrowserWindow.getAllWindows().some((item) =>
        item.webContents.getURL().includes("surface=approval-popover"),
      ),
    );
    addCheck(checks, "opening an entry dismisses the popover", remainingPopover === false);

    const prefs = await page.evaluate(() =>
      window.braidDesktop.getNotificationPreferences(),
    );
    addCheck(
      checks,
      "notification preferences default on/on/off",
      prefs.banners === true && prefs.sound === true && prefs.quietFocused === false,
      JSON.stringify(prefs),
    );
    const saved = await page.evaluate(() =>
      window.braidDesktop.setNotificationPreferences({
        banners: false,
        sound: true,
        quietFocused: true,
      }),
    );
    addCheck(
      checks,
      "notification preferences round trip through sidecar",
      saved.banners === false && saved.sound === true && saved.quietFocused === true,
      JSON.stringify(saved),
    );
    const prefsFile = path.join(sandbox.home, ".braid", "desktop-preferences.json");
    const prefsJson = JSON.parse(readFileSync(prefsFile, "utf8"));
    addCheck(
      checks,
      "preferences file uses camelCase under ~/.braid",
      prefsJson.banners === false &&
        prefsJson.sound === true &&
        prefsJson.quietFocused === true &&
        !("quiet_focused" in prefsJson),
      JSON.stringify(prefsJson),
    );

    const logResult = await page.evaluate(() =>
      window.braidDesktop.logWebview("warn", "native suite probe", "detail line"),
    );
    addCheck(checks, "webview log command resolves", logResult === undefined || logResult === null);
    await delay(500);
    const logDir = path.join(sandbox.home, ".braid", "logs");
    let foundLog = false;
    try {
      for (const name of readdirSync(logDir)) {
        if (readFileSync(path.join(logDir, name), "utf8").includes("native suite probe")) {
          foundLog = true;
        }
      }
    } catch {
      foundLog = false;
    }
    addCheck(checks, "webview log reaches redacted sidecar log file", foundLog);

    const badUrlScheme = await expectRejects(
      page.evaluate(() => window.braidDesktop.openExternalUrl("file:///etc/passwd")),
      "scheme",
    );
    const badUrlSpace = await expectRejects(
      page.evaluate(() =>
        window.braidDesktop.openExternalUrl("https://example.com/a b"),
      ),
    );
    const badReveal = await expectRejects(
      page.evaluate(() =>
        window.braidDesktop.revealInFileManager("-not-a-path"),
      ),
    );
    const badEditor = await expectRejects(
      page.evaluate(
        (root) => window.braidDesktop.openInExternalEditor(root, "powershell"),
        sandbox.repoRoot,
      ),
      "editor",
    );
    const badPick = await expectRejects(
      page.evaluate(() => window.braidDesktop.pickExternalPath("symlink")),
      "path kind",
    );
    const badWindowAction = await expectRejects(
      page.evaluate(() => window.braidDesktop.windowControl("explode")),
      "window action",
    );
    addCheck(
      checks,
      "native commands reject unsafe inputs before launch",
      badUrlScheme.rejected &&
        badUrlSpace.rejected &&
        badReveal.rejected &&
        badEditor.rejected &&
        badPick.rejected &&
        badWindowAction.rejected,
      JSON.stringify({
        badUrlScheme,
        badUrlSpace,
        badReveal,
        badEditor,
        badPick,
        badWindowAction,
      }),
    );

    addCheck(
      checks,
      "no renderer page errors",
      launched.pageErrors.length === 0,
      launched.pageErrors.join(" | "),
    );

    // Quit guard: app.quit() (the Cmd+Q path) must prompt, re-prompt after
    // Cancel, and exit once Quit is chosen.
    await app.evaluate(({ dialog }) => {
      globalThis.__braidQuitCalls = [];
      globalThis.__braidQuitChoice = 1;
      dialog.showMessageBoxSync = (...args) => {
        const options = args.at(-1) ?? {};
        globalThis.__braidQuitCalls.push({
          title: options.title ?? null,
          message: options.message ?? null,
          detail: options.detail ?? null,
          buttons: options.buttons ?? null,
        });
        return globalThis.__braidQuitChoice;
      };
    });
    const waitForQuitCalls = async (expected) => {
      for (let attempt = 0; attempt < 100; attempt += 1) {
        const calls = await app
          .evaluate(() => globalThis.__braidQuitCalls?.length ?? 0)
          .catch(() => 0);
        if (calls >= expected) {
          return calls;
        }
        await delay(100);
      }
      return app
        .evaluate(() => globalThis.__braidQuitCalls?.length ?? 0)
        .catch(() => 0);
    };
    await app.evaluate(({ app: electronApp }) => {
      electronApp.quit();
    });
    const firstQuitCalls = await waitForQuitCalls(1);
    const firstQuitPrompt = await app.evaluate(
      () => globalThis.__braidQuitCalls?.[0] ?? null,
    );
    addCheck(
      checks,
      "quit asks for confirmation",
      firstQuitCalls === 1 &&
        firstQuitPrompt?.buttons?.[0] === "Quit" &&
        firstQuitPrompt?.buttons?.[1] === "Cancel",
      JSON.stringify({ firstQuitCalls, firstQuitPrompt }),
    );
    await app.evaluate(({ app: electronApp }) => {
      electronApp.quit();
    });
    const secondQuitCalls = await waitForQuitCalls(2);
    addCheck(
      checks,
      "Cancel keeps the app running and the next quit re-prompts",
      secondQuitCalls === 2,
      String(secondQuitCalls),
    );
    const closed = new Promise((resolve) => {
      app.once("close", () => resolve(true));
    });
    await app.evaluate(({ dialog, app: electronApp }) => {
      globalThis.__braidQuitChoice = 0;
      electronApp.quit();
    });
    const quitClosed = await Promise.race([
      closed,
      delay(15_000).then(() => false),
    ]);
    addCheck(checks, "choosing Quit exits the app", quitClosed === true);
  } finally {
    await closeElectron(app);
    await sandbox.cleanup();
  }
  return checks;
}
