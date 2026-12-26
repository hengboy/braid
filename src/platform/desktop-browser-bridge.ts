import type { BrowserSession } from "@braid/protocol-ts";
import {
  getDesktopBrowserBridge,
  hasDesktopBrowserBridge as hasAdapterDesktopBrowserBridge,
} from "./electron-adapter";

export { getDesktopBrowserBridge };

export type DesktopBrowserSurfaceDescriptor = {
  session: BrowserSession;
  partition: string;
  markerUrl: string;
};

/** True when this renderer can host browser pages in Electron webviews. */
export function hasDesktopBrowserBridge(): boolean {
  return hasAdapterDesktopBrowserBridge();
}

export async function desktopBrowserCall<T>(
  action: string,
  payload: Record<string, unknown> = {},
): Promise<T> {
  return (await getDesktopBrowserBridge().call(action, payload)) as T;
}

export function prepareDesktopBrowserSurface(args: {
  sessionId: string;
  spaceId: string;
  url: string;
  threadId?: string | null;
}): Promise<DesktopBrowserSurfaceDescriptor> {
  return desktopBrowserCall<DesktopBrowserSurfaceDescriptor>("prepareSurface", {
    sessionId: args.sessionId,
    spaceId: args.spaceId,
    url: args.url,
    threadId: args.threadId ?? null,
  });
}

export function registerDesktopBrowserGuest(args: {
  sessionId: string;
  webContentsId: number;
  initialUrl: string;
}): Promise<{ session: BrowserSession }> {
  return desktopBrowserCall("registerGuest", args);
}

export function unregisterDesktopBrowserGuest(args: {
  sessionId: string;
  webContentsId?: number;
}): Promise<void> {
  return desktopBrowserCall("unregisterGuest", args);
}

/** Report the mounted panel size so the hub can adapt page width/zoom to fit. */
export function syncDesktopBrowserViewport(args: {
  sessionId: string;
  width: number;
  height: number;
  fitWidth: boolean;
}): Promise<void> {
  return desktopBrowserCall("syncViewport", args);
}
