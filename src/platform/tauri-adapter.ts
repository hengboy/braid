import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { relaunch } from "@tauri-apps/plugin-process";
import {
  check,
  type DownloadEvent,
  type Update,
} from "@tauri-apps/plugin-updater";
import type {
  ApprovalOpenTarget,
  ApprovalPopoverEntry,
  AppUpdateInfo,
  DesktopEnvironment,
  DesktopUiState,
  LocalHostEndpoint,
  NotificationPreferences,
  Platform,
  TrayAction,
  WindowBounds,
} from "./types";

/** Payload the desktop shell returns from `get_local_host_endpoint`. */
type DesktopHostEndpoint = {
  host_id: string;
  ws_url: string;
  http_url: string;
  session_token: string;
  proxy_url: string;
};

/** Payload the desktop shell returns from `desktop_environment`. */
type DesktopEnvironmentPayload = {
  os: string;
  arch: string;
  apple_silicon: boolean;
};

/**
 * Desktop adapter. The embedded host is started by the shell, which exposes
 * its loopback endpoint and in-memory token through native IPC. The shell's
 * field names are translated into the connection info the workbench consumes.
 */
export function createTauriAdapter(): Platform {
  // One checked update is reused until it installs, so the displayed version
  // and notes always describe the artifact that is downloaded.
  let pendingUpdate: Update | null = null;
  // Loopback relay URL returned by the embedded host; updater traffic uses it too.
  let proxyUrl: string | undefined;

  return {
    mode: "tauri",
    async getLocalHostEndpoint(): Promise<LocalHostEndpoint> {
      const endpoint = await invoke<DesktopHostEndpoint>(
        "get_local_host_endpoint",
      );
      proxyUrl = endpoint.proxy_url || undefined;
      return {
        host_id: endpoint.host_id,
        base_url: endpoint.http_url,
        ws_url: endpoint.ws_url,
        token: endpoint.session_token,
      };
    },
    pickDirectory: () => invoke<string | null>("pick_directory"),
    pickExternalPath: (kind) =>
      invoke<string | null>("pick_external_path", { kind }),
    saveTextFile: (request) =>
      invoke<string | null>("save_text_file", {
        suggestedName: request.suggestedName,
        content: request.content,
      }),
    openInExternalEditor: (path) =>
      invoke<void>("open_in_external_editor", { path }),
    revealInFileManager: (path) =>
      invoke<void>("reveal_in_file_manager", { path }),
    openExternalUrl: (url) => invoke<void>("open_external_url", { url }),
    windowControl: (action) => invoke<void>("window_control", { action }),
    getMainWindowBounds: async () => {
      const bounds = await invoke<WindowBounds>("get_main_window_bounds");
      return {
        x: bounds.x,
        y: bounds.y,
        width: bounds.width,
        height: bounds.height,
      };
    },
    logWebview: (level, message, detail) =>
      invoke<void>("log_webview", { level, message, detail }),
    updateTrayBadge: (count) => invoke<void>("update_tray_badge", { count }),
    updateTrayMenu: (model) => invoke<void>("update_tray_menu", { model }),
    onTrayAction: (listener) =>
      listen<TrayAction>("braid://tray-action", (event) =>
        listener(event.payload),
      ),
    showApprovalPopover: (entries) =>
      invoke<void>("show_approval_popover", { entries }),
    hideApprovalPopover: () => invoke<void>("hide_approval_popover"),
    holdApprovalPopover: (holding) =>
      invoke<void>("hold_approval_popover", { holding }),
    getApprovalPopoverState: () =>
      invoke<ApprovalPopoverEntry[]>("approval_popover_state"),
    resizeApprovalPopover: (height) =>
      invoke<void>("resize_approval_popover", { height }),
    openApprovalPopoverEntry: (target) =>
      invoke<void>("open_approval_entry", {
        hostId: target.hostId,
        threadId: target.threadId,
        projectId: target.projectId,
      }),
    onApprovalOpen: (listener) =>
      listen<ApprovalOpenTarget>("braid://approval-open", (event) =>
        listener(event.payload),
      ),
    async getDesktopEnvironment(): Promise<DesktopEnvironment> {
      const environment = await invoke<DesktopEnvironmentPayload>(
        "desktop_environment",
      );
      return {
        os: environment.os,
        arch: environment.arch,
        appleSilicon: environment.apple_silicon,
      };
    },
    async checkAppUpdate(): Promise<AppUpdateInfo | null> {
      const update = await check(proxyUrl ? { proxy: proxyUrl } : undefined);
      pendingUpdate = update;
      if (!update) {
        return null;
      }
      return {
        currentVersion: update.currentVersion,
        version: update.version,
        date: update.date ?? null,
        releaseNotes: update.body ?? null,
      };
    },
    async downloadAndInstallAppUpdate(onProgress) {
      const update =
        pendingUpdate ??
        (await check(proxyUrl ? { proxy: proxyUrl } : undefined));
      if (!update) {
        throw new Error("no desktop update is available");
      }
      let downloaded = 0;
      let contentLength: number | null = null;
      await update.downloadAndInstall((event: DownloadEvent) => {
        if (event.event === "Started") {
          downloaded = 0;
          contentLength = event.data.contentLength ?? null;
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
        } else {
          downloaded = contentLength ?? downloaded;
        }
        onProgress?.({ downloaded, contentLength });
      });
      pendingUpdate = null;
    },
    relaunchApp: () => relaunch(),
    getNotificationPreferences: () =>
      invoke<NotificationPreferences>("get_notification_preferences"),
    setNotificationPreferences: (preferences) =>
      invoke<NotificationPreferences>("set_notification_preferences", {
        preferences,
      }),
    exportDesktopUiState: (state) =>
      invoke<void>("export_desktop_ui_state", { state }),
  };
}
