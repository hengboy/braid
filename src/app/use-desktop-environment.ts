import { useEffect, useState } from "react";
import type { DesktopEnvironment } from "../platform";
import { getPlatform, platformMode } from "../platform";

/**
 * Reads the desktop shell's environment once and keeps the tray badge in step
 * with the aggregated approval count. Both are OS-surface concerns, so the
 * workbench only consumes the derived title-bar flag.
 */
export function useDesktopEnvironment(
  manager: unknown,
  totalPendingApprovals: number,
): { macTitlebar: boolean } {
  // The macOS overlay title bar lets page content extend under the traffic
  // lights, so the shell reserves that row only in the desktop shell when the
  // reported environment reads `macos`, the value Rust's
  // `std::env::consts::OS` carries on macOS. A browser tab reports no titlebar
  // state even when the host descriptor names macOS. A missing bridge method
  // or a rejected read leaves the environment absent, and the shell renders
  // with its native chrome.
  const [environment, setEnvironment] = useState<DesktopEnvironment | null>(
    null,
  );
  const [, setWindowVisible] = useState(true);
  useEffect(() => {
    if (platformMode !== "desktop") {
      return;
    }
    // Electron keeps the renderer alive while hidden and disables background
    // throttling, so `document.hidden` does not reflect the real window state.
    // The preload mirrors the main process visibility onto the root dataset
    // and dispatches this event; mirror it back into React state here only so
    // future effects can depend on it, while CSS/animations read the dataset.
    const root = document.documentElement;
    const sync = () => {
      setWindowVisible(root.dataset.windowVisible !== "false");
    };
    sync();
    window.addEventListener("braid:window-visibility", sync);
    return () => {
      window.removeEventListener("braid:window-visibility", sync);
    };
  }, []);
  useEffect(() => {
    if (platformMode !== "desktop") {
      return;
    }
    let active = true;
    void getPlatform()
      .then((platform) => {
        const read = platform.getDesktopEnvironment;
        if (!active || !read) {
          return;
        }
        return read.call(platform).then((value) => {
          if (active) {
            setEnvironment(value);
          }
        });
      })
      .catch(() => {
        // An unavailable desktop bridge keeps the native window chrome.
      });
    return () => {
      active = false;
    };
  }, []);

  // The tray badge mirrors the aggregated pending approval count and clears
  // when nothing waits. A browser build has no tray to update.
  useEffect(() => {
    if (!manager || platformMode !== "desktop") {
      return;
    }
    let active = true;
    void getPlatform()
      .then((platform) => {
        if (active) {
          return platform.updateTrayBadge(
            totalPendingApprovals > 0 ? totalPendingApprovals : null,
          );
        }
      })
      .catch(() => {
        // A missing desktop bridge leaves the badge untouched.
      });
    return () => {
      active = false;
    };
  }, [manager, totalPendingApprovals]);

  return {
    macTitlebar: platformMode === "desktop" && environment?.os === "macos",
  };
}
