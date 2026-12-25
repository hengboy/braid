import type {
  ApprovalOpenTarget,
  ApprovalPopoverEntry,
  AppUpdateInfo,
  AppUpdateProgress,
  DesktopEnvironment,
  LocalHostEndpoint,
  NotificationPreferences,
  Platform,
  TrayAction,
  TrayMenuModel,
  WindowBounds,
} from "./types";

type MigrationBootstrapResult = {
  status: "none" | "corrupt" | "valid";
  entries: Record<string, string>;
  reason?: string;
};

/** Host endpoint returned by the sidecar handshake through preload. */
type DesktopHostEndpoint = {
  host_id: string;
  ws_url: string;
  http_url: string;
  session_token: string;
  proxy_url: string;
};

/** Surface the sandboxed preload exposes as `window.braidDesktop`. */
export type BraidDesktopBridge = {
  getLocalHostEndpoint(): Promise<DesktopHostEndpoint>;
  pickDirectory(): Promise<string | null>;
  pickExternalPath(kind: "file" | "directory"): Promise<string | null>;
  saveTextFile(request: {
    suggestedName: string;
    content: string;
  }): Promise<string | null>;
  openInExternalEditor(path: string, editor?: string | null): Promise<void>;
  revealInFileManager(path: string): Promise<void>;
  openExternalUrl(url: string): Promise<void>;
  windowControl(action: string): Promise<void>;
  getMainWindowBounds(): Promise<WindowBounds>;
  logWebview(level: string, message: string, detail?: string): Promise<void>;
  updateTrayBadge(count: number | null): Promise<void>;
  updateTrayMenu(model: TrayMenuModel): Promise<void>;
  onTrayAction(listener: (action: TrayAction) => void): () => void;
  showApprovalPopover(entries: ApprovalPopoverEntry[]): Promise<void>;
  hideApprovalPopover(): Promise<void>;
  holdApprovalPopover(holding: boolean): Promise<void>;
  getApprovalPopoverState(): Promise<ApprovalPopoverEntry[]>;
  resizeApprovalPopover(height: number): Promise<void>;
  openApprovalPopoverEntry(target: ApprovalOpenTarget): Promise<void>;
  onApprovalOpen(listener: (target: ApprovalOpenTarget) => void): () => void;
  getDesktopEnvironment(): Promise<DesktopEnvironment>;
  checkAppUpdate(): Promise<AppUpdateInfo | null>;
  downloadAndInstallAppUpdate(
    onProgress: (progress: AppUpdateProgress) => void,
  ): Promise<void>;
  relaunchApp(): Promise<void>;
  getNotificationPreferences(): Promise<NotificationPreferences>;
  setNotificationPreferences(
    preferences: NotificationPreferences,
  ): Promise<NotificationPreferences>;
  browser?: {
    call(action: string, payload?: unknown): Promise<unknown>;
    onEvent(listener: (message: unknown) => void): () => void;
  };
  migrationBootstrap?(): MigrationBootstrapResult;
  migrationComplete?(summary: {
    imported: string[];
    skipped: string[];
  }): boolean;
  dispose?(): void;
};

declare global {
  interface Window {
    braidDesktop?: BraidDesktopBridge;
  }
}

function bridge(): BraidDesktopBridge {
  if (typeof window === "undefined" || !window.braidDesktop) {
    throw new Error("the Braid desktop bridge is unavailable");
  }
  return window.braidDesktop;
}

/** Whether the preload exposes the local Electron browser hub bridge. */
export function hasDesktopBrowserBridge(): boolean {
  return typeof window !== "undefined" && Boolean(window.braidDesktop?.browser);
}

/** Narrow accessor for the local Electron browser hub bridge. */
export function getDesktopBrowserBridge(): NonNullable<
  BraidDesktopBridge["browser"]
> {
  const browser = bridge().browser;
  if (!browser) {
    throw new Error("the Electron desktop browser bridge is unavailable");
  }
  return browser;
}

/**
 * Electron adapter. The preload exposes only method whitelists on
 * `window.braidDesktop`; this adapter maps them to the workbench Platform
 * contract without the renderer ever importing Electron.
 */
export function createElectronAdapter(): Platform {
  return {
    mode: "desktop",
    async getLocalHostEndpoint(): Promise<LocalHostEndpoint> {
      const endpoint = await bridge().getLocalHostEndpoint();
      return {
        host_id: endpoint.host_id,
        base_url: endpoint.http_url,
        ws_url: endpoint.ws_url,
        token: endpoint.session_token,
      };
    },
    pickDirectory: () => bridge().pickDirectory(),
    pickExternalPath: (kind) => bridge().pickExternalPath(kind),
    saveTextFile: (request) => bridge().saveTextFile(request),
    openInExternalEditor: async (path) => {
      await bridge().openInExternalEditor(path);
    },
    revealInFileManager: async (path) => {
      await bridge().revealInFileManager(path);
    },
    openExternalUrl: async (url) => {
      await bridge().openExternalUrl(url);
    },
    windowControl: async (action) => {
      await bridge().windowControl(action);
    },
    getMainWindowBounds: async () => {
      const bounds = await bridge().getMainWindowBounds();
      return {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
      };
    },
    logWebview: async (level, message, detail) => {
      await bridge().logWebview(level, message, detail);
    },
    updateTrayBadge: async (count) => {
      await bridge().updateTrayBadge(count);
    },
    updateTrayMenu: async (model) => {
      await bridge().updateTrayMenu(model);
    },
    onTrayAction: async (listener) => bridge().onTrayAction(listener),
    showApprovalPopover: async (entries) => {
      await bridge().showApprovalPopover(entries);
    },
    hideApprovalPopover: async () => {
      await bridge().hideApprovalPopover();
    },
    holdApprovalPopover: async (holding) => {
      await bridge().holdApprovalPopover(holding);
    },
    getApprovalPopoverState: () => bridge().getApprovalPopoverState(),
    resizeApprovalPopover: async (height) => {
      await bridge().resizeApprovalPopover(height);
    },
    openApprovalPopoverEntry: async (target) => {
      await bridge().openApprovalPopoverEntry(target);
    },
    onApprovalOpen: async (listener) => bridge().onApprovalOpen(listener),
    getDesktopEnvironment: () => bridge().getDesktopEnvironment(),
    checkAppUpdate: () => bridge().checkAppUpdate(),
    downloadAndInstallAppUpdate: (onProgress) =>
      bridge().downloadAndInstallAppUpdate((progress) =>
        onProgress?.(progress),
      ),
    relaunchApp: () => bridge().relaunchApp(),
    getNotificationPreferences: () => bridge().getNotificationPreferences(),
    setNotificationPreferences: (preferences) =>
      bridge().setNotificationPreferences(preferences),
  };
}
