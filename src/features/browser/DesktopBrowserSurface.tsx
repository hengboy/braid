import { useEffect, useRef, useState } from "react";
import { cn } from "@/lib/utils";
import {
  prepareDesktopBrowserSurface,
  registerDesktopBrowserGuest,
  unregisterDesktopBrowserGuest,
} from "../../platform/desktop-browser-bridge";

type WebviewElement = HTMLElement & {
  getWebContentsId(): number;
};

export type DesktopBrowserSurfaceProps = {
  sessionId: string;
  spaceId: string;
  threadId?: string | null;
  initialUrl: string;
  visible?: boolean;
  inputLocked?: boolean;
  onTakeControl?: () => void;
  className?: string;
};

/**
 * Native Electron browser surface aligned with Orca's local browser model:
 * the renderer mounts a sandboxed <webview> guest, while the main-process
 * BrowserHub gates attachment, owns navigation state and drives CDP actions.
 */
export function DesktopBrowserSurface({
  sessionId,
  spaceId,
  threadId,
  initialUrl,
  visible = true,
  inputLocked = false,
  onTakeControl,
  className,
}: DesktopBrowserSurfaceProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const webviewRef = useRef<WebviewElement | null>(null);
  const initialUrlRef = useRef(initialUrl);
  initialUrlRef.current = initialUrl;
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const webview = webviewRef.current;
    if (webview) {
      webview.style.display = visible ? "flex" : "none";
    }
  }, [visible]);

  useEffect(() => {
    const container = containerRef.current;
    if (!container) {
      return;
    }
    let disposed = false;
    let registeredWebContentsId: number | null = null;
    setError(null);

    const webview = document.createElement("webview") as WebviewElement;
    webviewRef.current = webview;
    webview.style.display = visibleRef.current ? "flex" : "none";
    webview.style.flex = "1";
    webview.style.width = "100%";
    webview.style.height = "100%";
    webview.style.border = "none";
    webview.style.background = "#ffffff";

    let cleanupListeners = (): void => {};

    const registration = prepareDesktopBrowserSurface({
      sessionId,
      spaceId,
      url: initialUrlRef.current,
      threadId,
    })
      .then((descriptor) => {
        if (disposed) {
          return;
        }
        webview.setAttribute("partition", descriptor.partition);
        webview.setAttribute(
          "webpreferences",
          "contextIsolation=yes,sandbox=yes,nodeIntegration=no,disableHtmlFullscreenWindowResize",
        );
        webview.setAttribute("src", descriptor.markerUrl);

        const onDomReady = (): void => {
          if (disposed || registeredWebContentsId !== null) {
            return;
          }
          let webContentsId = 0;
          try {
            webContentsId = webview.getWebContentsId();
          } catch {
            webContentsId = 0;
          }
          if (!Number.isFinite(webContentsId) || webContentsId <= 0) {
            setError("browser guest did not expose a webContents id");
            return;
          }
          registeredWebContentsId = webContentsId;
          void registerDesktopBrowserGuest({
            sessionId,
            webContentsId,
            initialUrl: initialUrlRef.current,
          }).catch((reason: unknown) => {
            if (!disposed) {
              setError(
                reason instanceof Error
                  ? reason.message
                  : "browser guest registration failed",
              );
            }
          });
        };
        webview.addEventListener("dom-ready", onDomReady);
        cleanupListeners = () => {
          webview.removeEventListener("dom-ready", onDomReady);
        };
        container.appendChild(webview);
      })
      .catch((reason: unknown) => {
        if (!disposed) {
          setError(
            reason instanceof Error
              ? reason.message
              : "could not prepare the Electron browser surface",
          );
        }
      });

    return () => {
      disposed = true;
      cleanupListeners();
      void registration;
      if (registeredWebContentsId !== null) {
        void unregisterDesktopBrowserGuest({
          sessionId,
          webContentsId: registeredWebContentsId,
        }).catch(() => {});
      }
      webview.remove();
      if (webviewRef.current === webview) {
        webviewRef.current = null;
      }
    };
  }, [sessionId, spaceId, threadId]);

  return (
    <div
      data-browser-desktop-surface={sessionId}
      className={cn(
        "relative flex min-h-0 min-w-0 flex-1 overflow-hidden bg-background",
        !visible && "invisible pointer-events-none",
        className,
      )}
    >
      <div ref={containerRef} className="flex min-h-0 min-w-0 flex-1" />
      {inputLocked ? (
        <button
          type="button"
          data-testid="browser-desktop-surface-agent-shield"
          className="absolute inset-0 z-10 flex cursor-pointer items-center justify-center bg-transparent"
          aria-label="Take over browser control"
          onClick={() => onTakeControl?.()}
        >
          <span className="rounded-full border border-border-strong bg-surface-raised/95 px-3 py-1.5 text-xs font-medium text-foreground shadow-lg backdrop-blur">
            Agent is controlling this page — click to take over
          </span>
        </button>
      ) : null}
      {error ? (
        <div
          role="alert"
          className="absolute inset-x-3 top-3 z-20 rounded-lg border border-danger/50 bg-danger-surface/95 px-3 py-2 text-xs text-danger shadow-lg"
        >
          {error}
        </div>
      ) : null}
    </div>
  );
}
