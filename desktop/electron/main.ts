import fs from "node:fs";
import path from "node:path";
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  Notification,
  session,
} from "electron";
import { buildAppMenuTemplate, macAppMenuSpec } from "./app-menu";
import {
  CONTENT_SECURITY_POLICY,
  registerAppPrivileges,
  registerAppProtocol,
} from "./app-protocol";
import { DesktopBrowserHub } from "./browser-hub";

import { registerCommandHandlers } from "./commands";
import {
  APP_ID,
  APP_ORIGIN,
  buildSidecarEnv,
  configureAppPaths,
  dataDir,
  isAllowedRendererUrl,
  rendererDir,
  rendererEntryUrl,
  sidecarBinaryPath,
} from "./env";
import {
  bootstrapMigration,
  completeMigration,
  readMigrationFile,
} from "./migration";
import { applyBypassSwitches, configureSessionProxy } from "./net-proxy";
import { createNotificationController } from "./notifications";
import { PopoverController } from "./popover";
import {
  hardenSession,
  hardenWebContents,
  installDownloadHandler,
  secureWebPreferences,
} from "./security";
import { SidecarClient } from "./sidecar";
import { aboutFromDescriptor, TrayController } from "./tray";
import type { NotificationDraft } from "./types";
import { DesktopUpdater } from "./updater-controller";

type QuitState = "idle" | "confirming" | "allowQuit" | "installing";

configureAppPaths();
registerAppPrivileges();
applyBypassSwitches(app.commandLine);

let mainWindow: BrowserWindow | null = null;
let sidecar: SidecarClient | null = null;
let tray: TrayController | null = null;
let popover: PopoverController | null = null;
let updater: DesktopUpdater | null = null;
let quitState: QuitState = "idle";
let shuttingDown = false;

function revealMainWindow(): void {
  if (!mainWindow || mainWindow.isDestroyed()) {
    return;
  }
  if (mainWindow.isMinimized()) {
    mainWindow.restore();
  }
  mainWindow.show();
  mainWindow.focus();
  if (process.platform === "darwin") {
    app.dock?.show();
  }
}

async function stopSidecar(): Promise<void> {
  const current = sidecar;
  if (!current) {
    return;
  }
  await current.shutdown().catch(() => undefined);
}

async function handleQuitRequest(): Promise<void> {
  if (quitState === "allowQuit" || quitState === "installing") {
    return;
  }
  if (quitState === "confirming") {
    return;
  }
  quitState = "confirming";
  let busy = false;
  try {
    const status = await sidecar?.status();
    busy = Boolean(status?.has_active_turn || status?.has_running_pty);
  } catch {
    busy = false;
  }
  const title = busy ? "Braid is still working" : "Quit Braid?";
  const detail = busy
    ? "A turn or terminal session is still running. Quit Braid and stop it?"
    : "Are you sure you want to quit Braid?";
  const options: Electron.MessageBoxOptions = {
    type: "question",
    title,
    message: title,
    detail,
    buttons: ["Quit", "Cancel"],
    defaultId: 1,
    cancelId: 1,
    noLink: true,
  };
  const choice =
    mainWindow && !mainWindow.isDestroyed()
      ? dialog.showMessageBoxSync(mainWindow, options)
      : dialog.showMessageBoxSync(options);
  if (choice !== 0) {
    quitState = "idle";
    return;
  }
  quitState = "allowQuit";
  await stopSidecar();
  app.quit();
}

function requestQuit(): void {
  app.quit();
}

async function start(): Promise<void> {
  const preloadPath = path.join(__dirname, "preload.cjs");
  registerAppProtocol(rendererDir());

  const client = new SidecarClient({
    binaryPath: sidecarBinaryPath(),
    env: buildSidecarEnv(),
    dataDir: dataDir(),
    onLog: (line) => process.stderr.write(`[braid-desktop-host] ${line}\n`),
  });
  sidecar = client;
  client.on("unexpected-exit", (error: Error) => {
    if (
      quitState === "allowQuit" ||
      quitState === "installing" ||
      shuttingDown
    ) {
      return;
    }
    shuttingDown = true;
    const options: Electron.MessageBoxOptions = {
      type: "error",
      title: "Braid host stopped",
      message: "Braid's local host process stopped unexpectedly.",
      detail: error.message,
      buttons: ["Quit", "Restart"],
      defaultId: 0,
      cancelId: 0,
      noLink: true,
    };
    const choice =
      mainWindow && !mainWindow.isDestroyed()
        ? dialog.showMessageBoxSync(mainWindow, options)
        : dialog.showMessageBoxSync(options);
    if (choice === 1) {
      app.relaunch();
    }
    quitState = "allowQuit";
    app.exit(1);
  });

  let handshake: Awaited<ReturnType<SidecarClient["start"]>>;
  try {
    handshake = await client.start();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    dialog.showErrorBox("Braid failed to start", message);
    app.exit(1);
    return;
  }

  // The workbench default session and the updater partition share the host
  // relay proxy; loopback bypass keeps local host traffic direct.
  try {
    await configureSessionProxy(
      session.defaultSession,
      handshake.endpoint.proxy_url,
    );
  } catch (error) {
    process.stderr.write(
      `failed to configure the workbench relay proxy: ${String(error)}\n`,
    );
  }
  hardenSession(require("electron") as typeof import("electron"));
  installDownloadHandler(
    require("electron") as typeof import("electron"),
    dataDir(),
  );

  const win = new BrowserWindow({
    width: 1280,
    height: 832,
    minWidth: 720,
    minHeight: 480,
    title: "Braid",
    show: false,
    backgroundColor: "#0b0d11",
    ...(process.platform === "darwin"
      ? {
          titleBarStyle: "hidden" as const,
          trafficLightPosition: { x: 12, y: 14 },
        }
      : {}),
    webPreferences: secureWebPreferences({
      preloadPath,
      backgroundThrottling: false,
      webviewTag: true,
    }),
  });
  mainWindow = win;
  hardenWebContents(win.webContents, isAllowedRendererUrl, {
    allowWebviewTag: true,
  });
  const hub = new DesktopBrowserHub({
    statePath: path.join(dataDir(), "desktop-browser.json"),
    downloadsDir: path.join(dataDir(), "downloads"),
    getWindow: () => mainWindow,
  });
  hub.installWebviewPolicy(win);
  void hub
    .startBridgeServer()
    .then(({ url, token }) =>
      client.request<void>("register_browser_bridge", { url, token }),
    )
    .catch((error: unknown) => {
      process.stderr.write(
        `failed to register the Electron browser bridge: ${String(error)}\n`,
      );
    });

  const currentTray = new TrayController({
    showMainWindow: () => revealMainWindow(),
    onQuit: async () => {
      requestQuit();
    },
    onForwardAction: (action) => {
      win.webContents.send("braid://tray-action", action);
    },
    getAboutText: () =>
      aboutFromDescriptor(app.getVersion(), handshake.descriptor),
    onBadge: (payload) => {
      if (!win.isDestroyed()) {
        win.webContents.send("braid://tray-badge", payload);
      }
    },
  });
  tray = currentTray;
  currentTray.create();

  const approvalPopover = new PopoverController({
    preloadPath,
    getTrayBounds: () => currentTray.bounds,
    showMainWindow: () => revealMainWindow(),
    onForwardOpen: (target) => {
      if (!win.isDestroyed()) {
        win.webContents.send("braid://approval-open", target);
      }
    },
  });
  popover = approvalPopover;

  const desktopUpdater = new DesktopUpdater({
    proxyUrl: handshake.endpoint.proxy_url || null,
    log: (level, message, detail) => {
      void client.logWebview(level, message, detail).catch(() => undefined);
    },
    prepareInstall: async () => {
      await client.detachForUpdate();
      quitState = "installing";
    },
    restoreQuitState: () => {
      if (quitState === "installing") {
        quitState = "idle";
      }
    },
    onProgress: (progress) => {
      if (!win.isDestroyed()) {
        win.webContents.send("braid://update-progress", progress);
      }
    },
  });
  updater = desktopUpdater;

  if (process.platform === "darwin") {
    Menu.setApplicationMenu(
      Menu.buildFromTemplate(
        buildAppMenuTemplate(macAppMenuSpec(), () => {
          requestQuit();
        }) as Electron.MenuItemConstructorOptions[],
      ),
    );
    app.setAboutPanelOptions({
      applicationName: "Braid",
      applicationVersion: app.getVersion(),
      version: `Protocol ${handshake.descriptor.protocol_version}`,
      credits: `Host: ${handshake.descriptor.display_name} (${handshake.descriptor.host_id})`,
    });
  } else {
    Menu.setApplicationMenu(null);
  }

  const notifications = createNotificationController({
    factory: (options) => {
      const notification = new Notification({
        title: options.title,
        body: options.body,
        ...(options.sound ? { sound: options.sound } : { silent: true }),
      });
      return {
        on: (event, listener) => {
          if (event === "click") {
            notification.on("click", () => listener());
          } else {
            notification.on("close", () => listener());
          }
        },
        show: () => notification.show(),
      };
    },
    onActivate: () => revealMainWindow(),
    onError: (error) => {
      void client
        .logWebview(
          "warn",
          "native notification could not be shown",
          error instanceof Error ? error.message : String(error),
        )
        .catch(() => undefined);
    },
  });
  client.on("notification", (draft: NotificationDraft) => {
    notifications.show(draft);
  });

  const migrationStatus = readMigrationFile(dataDir());
  registerCommandHandlers({
    sidecar: client,
    handshake,
    getMainWindow: () => mainWindow,
    tray: currentTray,
    popover: approvalPopover,
    updater: desktopUpdater,
    browser: hub,
    migration: {
      bootstrap: () => bootstrapMigration(dataDir()),
      complete: (summary) => {
        try {
          completeMigration(dataDir(), summary);
        } catch (error) {
          void client
            .logWebview(
              "warn",
              "desktop UI state migration marker could not be written",
              error instanceof Error ? error.message : String(error),
            )
            .catch(() => undefined);
        }
      },
    },
  });

  let lastVisible: boolean | null = null;
  const pushVisibility = () => {
    if (win.isDestroyed()) {
      return;
    }
    const visible = win.isVisible() && !win.isMinimized();
    const focused = win.isFocused();
    if (visible !== lastVisible) {
      lastVisible = visible;
      win.webContents.send("braid://visibility", { visible });
    }
    void client.setWindowFocused(focused).catch(() => undefined);
  };
  const windowEvents = win as unknown as NodeJS.EventEmitter;
  for (const event of [
    "show",
    "hide",
    "minimize",
    "restore",
    "focus",
    "blur",
  ]) {
    windowEvents.on(event, pushVisibility);
  }

  win.on("close", (event) => {
    if (
      quitState === "allowQuit" ||
      quitState === "installing" ||
      shuttingDown
    ) {
      return;
    }
    event.preventDefault();
    win.hide();
  });

  // Match the Tauri shell's web content recovery: log the crash through the
  // redacted sidecar log and reload the workbench.
  win.webContents.on("render-process-gone", (_event, details) => {
    void client
      .logWebview(
        "error",
        "web content process terminated; reloading webview",
        `reason=${details.reason} exitCode=${details.exitCode}`,
      )
      .catch(() => undefined);
    if (!win.isDestroyed()) {
      win.reload();
    }
  });

  // Windows shutdown/logout is never blocked; let the OS end the session and
  // release the sidecar through its stdin EOF/exit path.
  win.on("query-session-end", () => {
    quitState = "allowQuit";
  });
  win.on("session-end", () => {
    quitState = "allowQuit";
    void stopSidecar();
  });

  win.once("ready-to-show", () => {
    if (!win.isDestroyed()) {
      win.show();
    }
    if (migrationStatus.status === "corrupt") {
      void dialog.showMessageBox(win, {
        type: "warning",
        title: "Braid",
        message: "UI preferences were not migrated",
        detail: `The exported UI state file could not be read (${migrationStatus.reason}), so interface preferences were not migrated.`,
        buttons: ["OK"],
        noLink: true,
      });
    }
  });

  await win.loadURL(rendererEntryUrl());
  pushVisibility();
}

app.on("before-quit", (event) => {
  if (quitState === "allowQuit" || quitState === "installing") {
    return;
  }
  event.preventDefault();
  void handleQuitRequest();
});

app.on("activate", () => {
  revealMainWindow();
});

app.on("window-all-closed", () => {
  // The window hides on close; keep the host serving until an explicit quit.
});

app.on("will-quit", () => {
  if (quitState === "installing") {
    // The updater replaces the desktop app; the detached sidecar keeps serving work.
    tray?.dispose();
    return;
  }
  pushingShutdown();
});

function pushingShutdown(): void {
  if (shuttingDown) {
    return;
  }
  shuttingDown = true;
  void stopSidecar();
  tray?.dispose();
}

process.on("SIGINT", () => {
  quitState = "allowQuit";
  void stopSidecar().then(() => app.exit(0));
});
process.on("SIGTERM", () => {
  quitState = "allowQuit";
  void stopSidecar().then(() => app.exit(0));
});

app
  .whenReady()
  .then(start)
  .catch((error) => {
    const message =
      error instanceof Error ? (error.stack ?? error.message) : String(error);
    dialog.showErrorBox("Braid failed to start", message);
    app.exit(1);
  });

export { APP_ID, APP_ORIGIN, CONTENT_SECURITY_POLICY };
