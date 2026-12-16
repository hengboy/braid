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
  if (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in (window as object)
  ) {
    return "tauri";
  }
  return "web";
}

/** Host environment the workbench was booted into. */
export const platformMode: PlatformMode = detectPlatformMode();

let cached: Promise<Platform> | null = null;

/**
 * Resolves the platform adapter once. The Tauri adapter is imported lazily so
 * a same-origin browser bundle never loads the desktop IPC surface.
 */
export function getPlatform(): Promise<Platform> {
  if (!cached) {
    cached =
      platformMode === "tauri"
        ? import("./tauri-adapter").then((module) =>
            module.createTauriAdapter(),
          )
        : Promise.resolve(createWebAdapter());
  }
  return cached;
}
