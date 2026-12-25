import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DesktopBrowserSurface } from "../features/browser/DesktopBrowserSurface";

function installBridge() {
  const prepareSurface = vi.fn(async (_payload?: unknown) => ({
    session: {},
    partition: "persist:braid-local-space-1",
    markerUrl: "data:text/html,braid-browser-attach-token",
  }));
  const registerGuest = vi.fn(async (_payload?: unknown) => ({
    session: {},
  }));
  const unregisterGuest = vi.fn(async (_payload?: unknown) => undefined);
  window.braidDesktop = {
    ...(window.braidDesktop ?? {}),
    browser: {
      call: vi.fn(async (action: string, payload?: unknown) => {
        if (action === "prepareSurface") {
          return prepareSurface(payload);
        }
        if (action === "registerGuest") {
          return registerGuest(payload);
        }
        if (action === "unregisterGuest") {
          return unregisterGuest(payload);
        }
        return null;
      }),
      onEvent: vi.fn(() => () => {}),
    },
  } as typeof window.braidDesktop;
  return { prepareSurface, registerGuest, unregisterGuest };
}

function mockWebviewCreate() {
  const originalCreateElement = document.createElement.bind(document);
  const webviews: HTMLElement[] = [];
  const spy = vi.spyOn(document, "createElement").mockImplementation(((
    tagName: string,
    options?: ElementCreationOptions,
  ) => {
    const element = originalCreateElement(tagName, options);
    if (tagName.toLowerCase() === "webview") {
      Object.defineProperty(element, "getWebContentsId", {
        configurable: true,
        value: () => 42,
      });
      webviews.push(element);
    }
    return element;
  }) as typeof document.createElement);
  return { webviews, spy };
}

describe("DesktopBrowserSurface", () => {
  const originalBridge = window.braidDesktop;

  beforeEach(() => {
    window.braidDesktop = undefined;
  });

  afterEach(() => {
    window.braidDesktop = originalBridge;
    vi.restoreAllMocks();
  });

  it("mounts a sandboxed webview marker and registers the admitted guest", async () => {
    const bridge = installBridge();
    const { webviews } = mockWebviewCreate();
    const view = render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        threadId="thread-1"
        initialUrl="https://example.com/"
      />,
    );
    await waitFor(() => expect(bridge.prepareSurface).toHaveBeenCalledTimes(1));
    expect(bridge.prepareSurface).toHaveBeenCalledWith({
      sessionId: "session-1",
      spaceId: "space-1",
      url: "https://example.com/",
      threadId: "thread-1",
    });
    await waitFor(() => expect(webviews).toHaveLength(1));
    const webview = webviews[0];
    if (!webview) {
      throw new Error("webview was not created");
    }
    expect(webview.getAttribute("partition")).toBe(
      "persist:braid-local-space-1",
    );
    expect(webview.getAttribute("src")).toBe(
      "data:text/html,braid-browser-attach-token",
    );
    expect(webview.getAttribute("webpreferences")).toContain("sandbox=yes");
    expect(webview.getAttribute("webpreferences")).toContain(
      "nodeIntegration=no",
    );

    fireEvent(webview, new Event("dom-ready"));
    await waitFor(() =>
      expect(bridge.registerGuest).toHaveBeenCalledWith({
        sessionId: "session-1",
        webContentsId: 42,
        initialUrl: "https://example.com/",
      }),
    );

    view.unmount();
    await waitFor(() =>
      expect(bridge.unregisterGuest).toHaveBeenCalledWith({
        sessionId: "session-1",
        webContentsId: 42,
      }),
    );
  });

  it("shields a page when an agent owns control and takes over on click", async () => {
    installBridge();
    mockWebviewCreate();
    const onTakeControl = vi.fn();
    render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        inputLocked
        onTakeControl={onTakeControl}
      />,
    );
    const shield = await screen.findByTestId(
      "browser-desktop-surface-agent-shield",
    );
    fireEvent.click(shield);
    expect(onTakeControl).toHaveBeenCalledTimes(1);
  });
});
