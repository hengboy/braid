import type { Platform } from "./types";

function currentOrigin(): string {
  if (typeof window === "undefined") {
    return "http://127.0.0.1";
  }
  return window.location.origin;
}

/**
 * Same-origin browser adapter. Pairing is redeemed through the host's HTTP
 * API, which sets an HttpOnly cookie, so no token ever reaches the page.
 * Directories are typed manually because the browser has no native picker.
 */
export function createWebAdapter(): Platform {
  return {
    mode: "web",
    async getLocalHostEndpoint() {
      const baseUrl = currentOrigin();
      const url = new URL(baseUrl);
      const wsProtocol = url.protocol === "https:" ? "wss:" : "ws:";
      return {
        base_url: baseUrl,
        ws_url: `${wsProtocol}//${url.host}/ws/rpc`,
      };
    },
    async pickDirectory() {
      return null;
    },
    async openInExternalEditor() {
      throw new Error(
        "opening an external editor is not available in browser mode",
      );
    },
    async revealInFileManager() {
      throw new Error(
        "revealing a path in the file manager is not available in browser mode",
      );
    },
    async windowControl(action) {
      if (action === "reload" && typeof window !== "undefined") {
        window.location.reload();
      }
      // Browsers own their window chrome; other actions stay no-ops.
    },
    async logWebview(level, message, detail) {
      const fn =
        level === "error"
          ? console.error
          : level === "warn"
            ? console.warn
            : console.info;
      if (detail) {
        fn(`[braid.webview] ${message}`, detail);
      } else {
        fn(`[braid.webview] ${message}`);
      }
    },
    async updateTrayBadge() {
      // No tray exists in browser mode.
    },
    async updateTrayMenu() {
      // No tray exists in browser mode.
    },
    async onTrayAction() {
      // Browser mode never receives tray actions.
      return () => {};
    },
    async showApprovalPopover() {
      // No native approval popover exists in browser mode.
    },
    async hideApprovalPopover() {
      // No native approval popover exists in browser mode.
    },
    async holdApprovalPopover() {
      // No native approval popover exists in browser mode.
    },
    async getApprovalPopoverState() {
      return [];
    },
    async resizeApprovalPopover() {
      // No native approval popover exists in browser mode.
    },
    async openApprovalPopoverEntry() {
      // No native approval popover exists in browser mode.
    },
    async onApprovalOpen() {
      // Browser mode never receives approval-open requests.
      return () => {};
    },
  };
}
