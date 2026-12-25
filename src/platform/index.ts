import type { Platform, PlatformMode } from "./types";
import { createWebAdapter } from "./web-adapter";

export type {
  ApprovalOpenTarget,
  ApprovalPopoverEntry,
  AppUpdateInfo,
  AppUpdateProgress,
  DesktopEnvironment,
  LocalHostEndpoint,
  NotificationPreferences,
  Platform,
  PlatformMode,
  TrayAction,
  TrayHostEntry,
  TrayMenuModel,
  TrayThreadEntry,
  WindowControlAction,
} from "./types";

function detectPlatformMode(): PlatformMode {
  if (typeof window !== "undefined" && "braidDesktop" in (window as object)) {
    return "desktop";
  }
  return "web";
}

/** Host environment the workbench was booted into. */
export const platformMode: PlatformMode = detectPlatformMode();

let cached: Promise<Platform> | null = null;

/**
 * Resolves the platform adapter once. The Electron adapter is imported lazily
 * so a same-origin browser bundle never loads the desktop IPC surface.
 */
export function getPlatform(): Promise<Platform> {
  if (!cached) {
    cached =
      platformMode === "desktop"
        ? import("./electron-adapter").then((module) =>
            module.createElectronAdapter(),
          )
        : Promise.resolve(createWebAdapter());
  }
  return cached;
}
