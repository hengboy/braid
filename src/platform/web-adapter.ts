import { isHttpUrl } from "../lib/url";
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
    async pickExternalPath() {
      return null;
    },
    async saveTextFile(request) {
      try {
        const blob = new Blob([request.content], {
          type: "text/markdown;charset=utf-8",
        });
        const url = URL.createObjectURL(blob);
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = request.suggestedName;
        // Firefox only follows the click when the anchor is in the document.
        document.body.append(anchor);
        anchor.click();
        anchor.remove();
        URL.revokeObjectURL(url);
        return request.suggestedName;
      } catch {
        // The browser cannot fail a save the way the native panel can, but a
        // blocked download still must not surface as an unhandled rejection.
        return null;
      }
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
    async openExternalUrl(url) {
      if (!isHttpUrl(url)) {
        throw new Error(
          `refusing to open a non-http(s) URL in the system browser: ${url}`,
        );
      }
      window.open(url, "_blank", "noopener,noreferrer");
    },
    async windowControl(action) {
      if (action === "reload" && typeof window !== "undefined") {
        window.location.reload();
      }
      // Browsers own their window chrome; other actions stay no-ops.
    },
    async getMainWindowBounds() {
      // Browser tabs have no native browser window to dock beside.
      return null;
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
    async updateTrayBadge() {},
    async updateTrayMenu() {},
    async onTrayAction() {
      return () => {};
    },
    async showApprovalPopover() {},
    async hideApprovalPopover() {},
    async holdApprovalPopover() {},
    async getApprovalPopoverState() {
      return [];
    },
    async resizeApprovalPopover() {},
    async openApprovalPopoverEntry() {},
    async onApprovalOpen() {
      return () => {};
    },
  };
}
