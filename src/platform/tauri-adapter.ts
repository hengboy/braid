import { invoke } from "@tauri-apps/api/core";
import type { LocalHostEndpoint, Platform } from "./types";

/**
 * Desktop adapter. The embedded host is started by the shell, which exposes
 * its loopback endpoint and in-memory token through native IPC.
 */
export function createTauriAdapter(): Platform {
  return {
    mode: "tauri",
    getLocalHostEndpoint: () =>
      invoke<LocalHostEndpoint>("get_local_host_endpoint"),
    pickDirectory: () => invoke<string | null>("pick_directory"),
    openInExternalEditor: (path) =>
      invoke<void>("open_in_external_editor", { path }),
    windowControl: (action) => invoke<void>("window_control", { action }),
    updateTrayBadge: (count) => invoke<void>("update_tray_badge", { count }),
  };
}
