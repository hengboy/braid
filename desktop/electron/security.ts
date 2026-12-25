import type {
  BrowserWindow,
  IpcMainEvent,
  IpcMainInvokeEvent,
  MenuItemConstructorOptions,
  Session,
  WebContents,
  WebPreferences,
} from "electron";
import { isAllowedRendererUrl } from "./env";

/** Runtime permissions allowed for the workbench origin. */
export const ALLOWED_PERMISSIONS = new Set(["clipboard-sanitized-write"]);

type ElectronModule = typeof import("electron");

/**
 * Harden the shared default session: deny every permission by default and
 * allow only sanitized clipboard writes to the trusted renderer origin.
 */
export function hardenSession(electron: ElectronModule): void {
  const session: Session = electron.session.defaultSession;
  session.setPermissionRequestHandler(
    (_contents, permission, callback, details) => {
      const url =
        typeof details?.requestingUrl === "string" ? details.requestingUrl : "";
      callback(
        ALLOWED_PERMISSIONS.has(permission) && isAllowedRendererUrl(url),
      );
    },
  );
  session.setPermissionCheckHandler(
    (_contents, permission, requestingOrigin) =>
      ALLOWED_PERMISSIONS.has(permission) &&
      (isAllowedRendererUrl(requestingOrigin) ||
        isAllowedRendererUrl(`${requestingOrigin}/`)),
  );
  hardenWebRequest(session);
}

/** Block new windows, webviews and navigation away from the app origin. */
export function hardenWebContents(
  contents: WebContents,
  allowedUrl: (url: string) => boolean,
  options: { allowWebviewTag?: boolean } = {},
): void {
  contents.setWindowOpenHandler(() => ({ action: "deny" }));
  contents.on("will-navigate", (event, url) => {
    if (!allowedUrl(url)) {
      event.preventDefault();
    }
  });
  if (!options.allowWebviewTag) {
    contents.on("will-attach-webview", (event) => {
      event.preventDefault();
    });
  }
}

function hardenWebRequest(session: Session): void {
  session.webRequest.onBeforeRequest((details, callback) => {
    // Block renderer-initiated file:// reads; app assets are served by app://.
    if (details.url.startsWith("file:")) {
      callback({ cancel: true });
      return;
    }
    callback({});
  });
}

export type TrustedWindowLookup = {
  isTrustedWindow: (win: BrowserWindow | null) => boolean;
};

/**
 * Validate every IPC sender: the frame URL must be a trusted renderer URL and
 * the sending window must be one the shell owns (main or approval popover).
 */
export function assertTrustedSender(
  electron: ElectronModule,
  event: IpcMainInvokeEvent | IpcMainEvent,
  windows: TrustedWindowLookup,
): BrowserWindow {
  const frameUrl = event.senderFrame?.url ?? "";
  if (!isAllowedRendererUrl(frameUrl)) {
    throw new Error("untrusted desktop IPC sender origin");
  }
  const win = electron.BrowserWindow.fromWebContents(event.sender);
  if (!win || !windows.isTrustedWindow(win)) {
    throw new Error("untrusted desktop IPC sender window");
  }
  return win;
}

export type SecureWindowOptions = {
  preloadPath: string;
  backgroundThrottling?: boolean;
  webviewTag?: boolean;
};

/** Shared webPreferences baseline for every shell window. */
export function secureWebPreferences(
  options: SecureWindowOptions,
): WebPreferences {
  return {
    preload: options.preloadPath,
    contextIsolation: true,
    sandbox: true,
    nodeIntegration: false,
    webSecurity: true,
    webviewTag: options.webviewTag ?? false,
    backgroundThrottling: options.backgroundThrottling ?? false,
  };
}

/** Apply will-download defaults so `<a download>` saves through Chromium. */
export function installDownloadHandler(
  electron: ElectronModule,
  dataDir: string,
): void {
  const path = require("node:path") as typeof import("node:path");
  const fs = require("node:fs") as typeof import("node:fs");
  const downloads = path.join(dataDir, "downloads");
  fs.mkdirSync(downloads, { recursive: true });
  electron.session.defaultSession.on("will-download", (_event, item) => {
    if (!item.getSavePath()) {
      const target = path.join(downloads, item.getFilename());
      item.setSavePath(target);
    }
  });
}

export type { MenuItemConstructorOptions };
