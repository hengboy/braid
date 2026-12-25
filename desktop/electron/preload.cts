// Sandboxed Electron preload. It must stay self-contained: only the Electron
// renderer API is required and no Node built-ins are available in Electron 45.
const { contextBridge, ipcRenderer } = require("electron") as typeof import("electron");

type BridgePayload = Record<string, unknown>;

function subscription(
  channel: string,
  register: (handler: (_event: unknown, payload: unknown) => void) => void,
  listener: (payload: unknown) => void,
): () => void {
  const handler = (_event: unknown, payload: unknown) => {
    listener(payload);
  };
  register(handler);
  return () => {
    ipcRenderer.removeListener(channel, handler);
  };
}

function subscribeTrayAction(listener: (payload: unknown) => void): () => void {
  return subscription(
    "braid://tray-action",
    (handler) => ipcRenderer.on("braid://tray-action", handler),
    listener,
  );
}

function subscribeApprovalOpen(listener: (payload: unknown) => void): () => void {
  return subscription(
    "braid://approval-open",
    (handler) => ipcRenderer.on("braid://approval-open", handler),
    listener,
  );
}

ipcRenderer.on("braid://visibility", (_event, payload: BridgePayload) => {
  const visible = (payload as { visible?: boolean })?.visible !== false;
  const root = document.documentElement;
  if (root) {
    if (visible) {
      delete root.dataset.windowVisible;
    } else {
      root.dataset.windowVisible = "false";
    }
  }
  window.dispatchEvent(new Event("braid:window-visibility"));
});

const bridge = {
  getLocalHostEndpoint: () =>
    ipcRenderer.invoke("braid:local-host-endpoint"),
  pickDirectory: () => ipcRenderer.invoke("braid:pick-directory"),
  pickExternalPath: (kind: "file" | "directory") =>
    ipcRenderer.invoke("braid:pick-external-path", kind),
  saveTextFile: (request: { suggestedName: string; content: string }) =>
    ipcRenderer.invoke("braid:save-text-file", request),
  openInExternalEditor: (path: string, editor?: string | null) =>
    ipcRenderer.invoke("braid:open-in-external-editor", {
      path,
      editor: editor ?? null,
    }),
  revealInFileManager: (path: string) =>
    ipcRenderer.invoke("braid:reveal-in-file-manager", path),
  openExternalUrl: (url: string) =>
    ipcRenderer.invoke("braid:open-external-url", url),
  windowControl: (action: string) =>
    ipcRenderer.invoke("braid:window-control", action),
  getMainWindowBounds: () =>
    ipcRenderer.invoke("braid:get-main-window-bounds"),
  logWebview: (level: string, message: string, detail?: string) =>
    ipcRenderer.invoke("braid:log-webview", { level, message, detail }),
  updateTrayBadge: (count: number | null) =>
    ipcRenderer.invoke("braid:update-tray-badge", count),
  updateTrayMenu: (model: unknown) =>
    ipcRenderer.invoke("braid:update-tray-menu", model),
  browser: {
    call: (action: string, payload?: unknown) =>
      ipcRenderer.invoke("braid:browser-call", action, payload ?? {}),
    onEvent: (listener: (message: unknown) => void) =>
      subscription(
        "braid://browser-event",
        (handler) => ipcRenderer.on("braid://browser-event", handler),
        listener,
      ),
  },
  onTrayAction: (listener: (action: unknown) => void) =>
    subscribeTrayAction(listener),
  showApprovalPopover: (entries: unknown) =>
    ipcRenderer.invoke("braid:show-approval-popover", entries),
  hideApprovalPopover: () => ipcRenderer.invoke("braid:hide-approval-popover"),
  holdApprovalPopover: (holding: boolean) =>
    ipcRenderer.invoke("braid:hold-approval-popover", holding),
  getApprovalPopoverState: () =>
    ipcRenderer.invoke("braid:get-approval-popover-state"),
  resizeApprovalPopover: (height: number) =>
    ipcRenderer.invoke("braid:resize-approval-popover", height),
  openApprovalPopoverEntry: (target: unknown) =>
    ipcRenderer.invoke("braid:open-approval-popover-entry", target),
  onApprovalOpen: (listener: (target: unknown) => void) =>
    subscribeApprovalOpen(listener),
  getDesktopEnvironment: () =>
    ipcRenderer.invoke("braid:desktop-environment"),
  checkAppUpdate: () => ipcRenderer.invoke("braid:check-app-update"),
  downloadAndInstallAppUpdate: async (
    onProgress: (progress: unknown) => void,
  ) => {
    const handler = (_event: unknown, progress: unknown) => {
      onProgress(progress);
    };
    ipcRenderer.on("braid://update-progress", handler);
    try {
      await ipcRenderer.invoke("braid:update-download");
    } finally {
      ipcRenderer.removeListener("braid://update-progress", handler);
    }
  },
  relaunchApp: () => ipcRenderer.invoke("braid:relaunch-app"),
  getNotificationPreferences: () =>
    ipcRenderer.invoke("braid:get-notification-preferences"),
  setNotificationPreferences: (preferences: unknown) =>
    ipcRenderer.invoke("braid:set-notification-preferences", preferences),
  // Synchronous migration helpers consumed by public/desktop-migration.js
  // before the workbench module script executes.
  migrationBootstrap: () =>
    ipcRenderer.sendSync("braid:migration:bootstrap"),
  migrationComplete: (summary: { imported: string[]; skipped: string[] }) =>
    ipcRenderer.sendSync("braid:migration:complete", summary),
};

contextBridge.exposeInMainWorld("braidDesktop", bridge);
