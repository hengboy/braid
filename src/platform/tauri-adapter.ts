import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { LocalHostEndpoint, Platform, TrayAction } from "./types";

/** Payload the desktop shell returns from `get_local_host_endpoint`. */
type DesktopHostEndpoint = {
  host_id: string;
  ws_url: string;
  http_url: string;
  session_token: string;
};

/**
 * Desktop adapter. The embedded host is started by the shell, which exposes
 * its loopback endpoint and in-memory token through native IPC. The shell's
 * field names are translated into the connection info the workbench consumes.
 */
export function createTauriAdapter(): Platform {
  return {
    mode: "tauri",
    async getLocalHostEndpoint(): Promise<LocalHostEndpoint> {
      const endpoint = await invoke<DesktopHostEndpoint>(
        "get_local_host_endpoint",
      );
      return {
        host_id: endpoint.host_id,
        base_url: endpoint.http_url,
        ws_url: endpoint.ws_url,
        token: endpoint.session_token,
      };
    },
    pickDirectory: () => invoke<string | null>("pick_directory"),
    openInExternalEditor: (path) =>
      invoke<void>("open_in_external_editor", { path }),
    revealInFileManager: (path) =>
      invoke<void>("reveal_in_file_manager", { path }),
    windowControl: (action) => invoke<void>("window_control", { action }),
    updateTrayBadge: (count) => invoke<void>("update_tray_badge", { count }),
    updateTrayMenu: (model) => invoke<void>("update_tray_menu", { model }),
    onTrayAction: (listener) =>
      listen<TrayAction>("braid://tray-action", (event) =>
        listener(event.payload),
      ),
  };
}
