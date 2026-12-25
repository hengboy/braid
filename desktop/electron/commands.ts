import fs from "node:fs";
import path from "node:path";
import {
  type BrowserWindow,
  dialog,
  type IpcMainInvokeEvent,
  ipcMain,
} from "electron";
import type { DesktopBrowserHub } from "./browser-hub";
import { isAllowedRendererUrl } from "./env";
import type { MigrationBootstrap } from "./migration";
import type { PopoverController } from "./popover";
import { assertTrustedSender, type TrustedWindowLookup } from "./security";
import type { SidecarClient } from "./sidecar";
import type { TrayController } from "./tray";
import type {
  DesktopEnvironmentWire,
  LocalHostEndpointWire,
  NotificationPreferences,
  SidecarReady,
} from "./types";
import type { DesktopUpdater } from "./updater-controller";

export type CommandDependencies = {
  sidecar: SidecarClient;
  handshake: SidecarReady;
  getMainWindow: () => BrowserWindow | null;
  tray: TrayController;
  popover: PopoverController;
  updater: DesktopUpdater;
  browser: DesktopBrowserHub;
  migration: {
    bootstrap: () => MigrationBootstrap;
    complete: (summary: { imported: string[]; skipped: string[] }) => void;
  };
};

function markdownFileName(suggestedName: string): string {
  return path.extname(suggestedName).length > 0
    ? suggestedName
    : `${suggestedName}.md`;
}

function windowControl(win: BrowserWindow, action: string): void {
  switch (action) {
    case "minimize":
      win.minimize();
      return;
    case "maximize":
      if (win.isMaximized()) {
        win.unmaximize();
      } else {
        win.maximize();
      }
      return;
    case "close":
      win.close();
      return;
    case "reload":
      win.reload();
      return;
    default:
      throw new Error(`unsupported window action \`${action}\``);
  }
}

/** Register every shell IPC handler with sender-origin and window validation. */
export function registerCommandHandlers(deps: CommandDependencies): void {
  const trusted: TrustedWindowLookup = {
    isTrustedWindow: (win) =>
      win !== null &&
      (win === deps.getMainWindow() || win === deps.popover.currentWindow),
  };
  const assert = (event: IpcMainInvokeEvent) =>
    assertTrustedSender(
      require("electron") as typeof import("electron"),
      event,
      trusted,
    );

  ipcMain.handle("braid:local-host-endpoint", (event) => {
    assert(event);
    return deps.handshake.endpoint satisfies LocalHostEndpointWire;
  });
  ipcMain.handle("braid:desktop-environment", (event) => {
    assert(event);
    return deps.handshake.desktop_environment satisfies DesktopEnvironmentWire;
  });
  ipcMain.handle("braid:pick-directory", async (event) => {
    const win = assert(event);
    const result = await dialog.showOpenDialog(win, {
      properties: ["openDirectory", "createDirectory"],
    });
    return result.canceled || result.filePaths.length === 0
      ? null
      : result.filePaths[0];
  });
  ipcMain.handle(
    "braid:pick-external-path",
    async (event, rawKind: unknown) => {
      const win = assert(event);
      const kind = String(rawKind);
      if (kind !== "file" && kind !== "directory") {
        throw new Error(`unsupported path kind \`${kind}\``);
      }
      const result = await dialog.showOpenDialog(win, {
        properties:
          kind === "directory"
            ? ["openDirectory", "createDirectory"]
            : ["openFile"],
      });
      return result.canceled || result.filePaths.length === 0
        ? null
        : result.filePaths[0];
    },
  );
  ipcMain.handle(
    "braid:save-text-file",
    async (
      event,
      request: { suggestedName?: string; content?: string } | undefined,
    ) => {
      const win = assert(event);
      const suggested = markdownFileName(
        String(request?.suggestedName ?? "braid"),
      );
      const content = String(request?.content ?? "");
      const result = await dialog.showSaveDialog(win, {
        defaultPath: suggested,
        filters: [{ name: "Markdown", extensions: ["md"] }],
      });
      if (result.canceled || !result.filePath) {
        return null;
      }
      await fs.promises.writeFile(result.filePath, content, "utf8");
      return result.filePath;
    },
  );
  ipcMain.handle(
    "braid:open-in-external-editor",
    async (event, args: { path?: unknown; editor?: unknown } | undefined) => {
      assert(event);
      const target = String(args?.path ?? "");
      const editor =
        typeof args?.editor === "string" && args.editor.trim().length > 0
          ? args.editor
          : null;
      await deps.sidecar.openInExternalEditor(target, editor);
    },
  );
  ipcMain.handle(
    "braid:reveal-in-file-manager",
    async (event, rawPath: unknown) => {
      assert(event);
      await deps.sidecar.revealInFileManager(String(rawPath ?? ""));
    },
  );
  ipcMain.handle("braid:open-external-url", async (event, rawUrl: unknown) => {
    assert(event);
    await deps.sidecar.openExternalUrl(String(rawUrl ?? ""));
  });
  ipcMain.handle("braid:window-control", async (event, rawAction: unknown) => {
    const win = assert(event);
    windowControl(win, String(rawAction ?? ""));
  });
  ipcMain.handle("braid:get-main-window-bounds", (event) => {
    const win = assert(event);
    const bounds = win.getBounds();
    return {
      x: bounds.x,
      y: bounds.y,
      width: bounds.width,
      height: bounds.height,
    };
  });
  ipcMain.handle(
    "braid:browser-call",
    async (
      event,
      rawAction: unknown,
      rawPayload: unknown,
    ): Promise<unknown> => {
      assert(event);
      const payload =
        rawPayload !== null &&
        typeof rawPayload === "object" &&
        !Array.isArray(rawPayload)
          ? (rawPayload as Record<string, unknown>)
          : {};
      return await deps.browser.call(String(rawAction ?? ""), payload);
    },
  );
  ipcMain.handle(
    "braid:log-webview",
    async (
      event,
      args:
        | { level?: unknown; message?: unknown; detail?: unknown }
        | undefined,
    ) => {
      assert(event);
      await deps.sidecar.logWebview(
        String(args?.level ?? "info"),
        String(args?.message ?? ""),
        typeof args?.detail === "string" ? args.detail : undefined,
      );
    },
  );
  ipcMain.handle("braid:update-tray-badge", (event, rawCount: unknown) => {
    assert(event);
    const count =
      typeof rawCount === "number" && Number.isFinite(rawCount)
        ? rawCount
        : null;
    deps.tray.setBadge(count);
  });
  ipcMain.handle("braid:update-tray-menu", (event, rawModel: unknown) => {
    assert(event);
    deps.tray.installMenu(rawModel);
  });
  ipcMain.handle(
    "braid:show-approval-popover",
    (event, rawEntries: unknown) => {
      assert(event);
      deps.popover.show(rawEntries);
    },
  );
  ipcMain.handle("braid:hide-approval-popover", (event) => {
    assert(event);
    deps.popover.hide();
  });
  ipcMain.handle(
    "braid:hold-approval-popover",
    (event, rawHolding: unknown) => {
      assert(event);
      deps.popover.hold(rawHolding === true);
    },
  );
  ipcMain.handle("braid:get-approval-popover-state", (event) => {
    assert(event);
    return deps.popover.snapshot();
  });
  ipcMain.handle(
    "braid:resize-approval-popover",
    (event, rawHeight: unknown) => {
      assert(event);
      deps.popover.resize(Number(rawHeight));
    },
  );
  ipcMain.handle(
    "braid:open-approval-popover-entry",
    (event, rawTarget: unknown) => {
      assert(event);
      deps.popover.openEntry(rawTarget);
    },
  );
  ipcMain.handle("braid:get-notification-preferences", async (event) => {
    assert(event);
    return deps.sidecar.getDesktopPreferences();
  });
  ipcMain.handle(
    "braid:set-notification-preferences",
    async (event, rawPreferences: unknown) => {
      assert(event);
      const preferences = rawPreferences as NotificationPreferences;
      return deps.sidecar.setDesktopPreferences(preferences);
    },
  );
  ipcMain.handle("braid:check-app-update", async (event) => {
    assert(event);
    return deps.updater.check();
  });
  ipcMain.handle("braid:update-download", async (event) => {
    assert(event);
    await deps.updater.download();
  });
  ipcMain.handle("braid:relaunch-app", async (event) => {
    assert(event);
    await deps.updater.quitAndInstall();
  });

  // Synchronous startup migration runs inside preload before page scripts.
  const assertMigrationSender = (event: Electron.IpcMainEvent) => {
    const electron = require("electron") as typeof import("electron");
    const win = electron.BrowserWindow.fromWebContents(event.sender);
    if (!win || !trusted.isTrustedWindow(win)) {
      throw new Error("untrusted desktop migration sender window");
    }
    const frameUrl = event.senderFrame?.url || event.sender.getURL();
    if (frameUrl && !isAllowedRendererUrl(frameUrl)) {
      throw new Error("untrusted desktop migration sender origin");
    }
  };
  ipcMain.on("braid:migration:bootstrap", (event) => {
    try {
      assertMigrationSender(event);
    } catch {
      event.returnValue = { status: "none", entries: {} };
      return;
    }
    event.returnValue = deps.migration.bootstrap();
  });
  ipcMain.on("braid:migration:complete", (event, summary: unknown) => {
    try {
      assertMigrationSender(event);
    } catch {
      event.returnValue = false;
      return;
    }
    if (
      summary !== null &&
      typeof summary === "object" &&
      Array.isArray((summary as { imported?: unknown }).imported) &&
      Array.isArray((summary as { skipped?: unknown }).skipped)
    ) {
      deps.migration.complete({
        imported: ((summary as { imported: unknown[] }).imported ?? []).map(
          String,
        ),
        skipped: ((summary as { skipped: unknown[] }).skipped ?? []).map(
          String,
        ),
      });
    }
    event.returnValue = true;
  });
}
