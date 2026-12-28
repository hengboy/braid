import type { BrowserGrabPayload, BrowserHandoff } from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BrowserPageAnnotationSelection } from "../features/browser/annotate/annotations/BrowserPageAnnotationOverlay";
import { createBrowserGrabHoverStore } from "../features/browser/annotate/grab/grab-hover-store";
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

function grabPayloadFixture(): BrowserGrabPayload {
  return {
    url: "https://example.com",
    title: "Example",
    tag_name: "button",
    selector: "#save",
    element_path: "body > form > button",
    role: "button",
    accessible_name: "Save",
    text_snippet: "Save",
    html_snippet: '<button id="save">Save</button>',
    css_classes: ["btn"],
    react_components: ["App"],
    source_file: "src/SaveButton.tsx",
    computed_styles: {},
    nearby_text: "Save changes",
    rect: { x: 40, y: 30, width: 200, height: 48 },
    screenshot_blob_sha256: null,
    captured_at: 1,
  };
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

  it("maps annotate pointer events to page CSS coordinates and renders hover and selection overlays", async () => {
    installBridge();
    mockWebviewCreate();
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 100,
      top: 50,
      width: 800,
      height: 600,
      right: 900,
      bottom: 650,
      x: 100,
      y: 50,
      toJSON: () => ({}),
    } as DOMRect);
    const store = createBrowserGrabHoverStore();
    const onGrabHover = vi.fn();
    const onGrabPick = vi.fn();
    const selection: BrowserPageAnnotationSelection = {
      payload: grabPayloadFixture(),
      phase: "actions",
      comment: "",
      busy: false,
      screenshotReady: false,
    };
    render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        interactMode="annotate"
        grabHoverStore={store}
        zoomPercent={200}
        onGrabHover={onGrabHover}
        onGrabPick={onGrabPick}
        annotationSelection={selection}
        canAddPageAnnotationToChat
      />,
    );
    const capture = screen.getByTestId(
      "browser-desktop-surface-annotation-capture",
    );
    expect(capture).toHaveClass("cursor-crosshair");

    fireEvent.pointerMove(capture, { clientX: 300, clientY: 250 });
    expect(onGrabHover).toHaveBeenCalledTimes(1);
    expect(onGrabHover).toHaveBeenCalledWith(100, 100);

    act(() => {
      store.set({
        found: true,
        rect: { x: 100, y: 50, width: 200, height: 100 },
        tag_name: "button",
        role: "button",
        label: "Save",
        component_name: "SaveButton",
        source_file: "src/SaveButton.tsx",
      });
    });
    const highlight = await screen.findByTestId("browser-grab-hover-highlight");
    expect(highlight.style.left).toBe("25%");
    expect(highlight.style.width).toBe("50%");

    fireEvent.pointerDown(capture, {
      clientX: 300,
      clientY: 250,
      button: 0,
    });
    expect(onGrabPick).toHaveBeenCalledTimes(1);
    expect(onGrabPick).toHaveBeenCalledWith(100, 100);
    fireEvent.click(capture, { clientX: 300, clientY: 250 });
    expect(onGrabPick).toHaveBeenCalledTimes(1);

    const overlay = await screen.findByTestId(
      "browser-page-annotation-overlay",
    );
    expect(
      overlay.querySelector(
        '[data-testid="browser-page-annotation-box"][data-selection="true"]',
      ),
    ).not.toBeNull();
    const actions = await screen.findByTestId(
      "browser-page-annotation-actions",
    );
    expect(within(actions).getByTestId("annotate-comment")).toHaveTextContent(
      "Comment",
    );
    expect(within(actions).getByTestId("annotate-add-chat")).toHaveTextContent(
      "Add to Chat",
    );
  });

  it("keeps emulated viewport mapping invertible and reports the display viewport", async () => {
    installBridge();
    mockWebviewCreate();
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      width: 800,
      height: 600,
      right: 800,
      bottom: 600,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    } as DOMRect);
    const store = createBrowserGrabHoverStore();
    const onGrabHover = vi.fn();
    const onViewportSizeChange = vi.fn();
    render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        interactMode="annotate"
        grabHoverStore={store}
        zoomPercent={125}
        emulatedViewport={{ width: 375, height: 667 }}
        onGrabHover={onGrabHover}
        onViewportSizeChange={onViewportSizeChange}
      />,
    );
    await waitFor(() =>
      expect(onViewportSizeChange).toHaveBeenCalledWith(640, 480),
    );
    const capture = screen.getByTestId(
      "browser-desktop-surface-annotation-capture",
    );
    fireEvent.pointerMove(capture, { clientX: 250, clientY: 125 });
    expect(onGrabHover).toHaveBeenCalledWith(200, 100);

    act(() => {
      store.set({
        found: true,
        rect: { x: 200, y: 100, width: 100, height: 40 },
        tag_name: "button",
        role: "button",
        label: "Save",
        component_name: "SaveButton",
        source_file: "src/SaveButton.tsx",
      });
    });
    const highlight = await screen.findByTestId("browser-grab-hover-highlight");
    expect(parseFloat(highlight.style.left)).toBeCloseTo(31.25, 4);
    expect(parseFloat(highlight.style.top)).toBeCloseTo(20.8333, 3);
    expect(parseFloat(highlight.style.width)).toBeCloseTo(15.625, 4);
    expect(parseFloat(highlight.style.height)).toBeCloseTo(8.3333, 3);
  });

  it("renders the shared handoff card with actions, busy and error states", async () => {
    installBridge();
    mockWebviewCreate();
    const onOpenNativeWindow = vi.fn();
    const onReturnControl = vi.fn();
    const onCancelHandoff = vi.fn();
    const onExtendHandoff = vi.fn();
    const handoff: BrowserHandoff = {
      handoff_id: "handoff-1",
      session_id: "session-1",
      thread_id: "thread-1",
      turn_id: null,
      reason: "请在页面完成登录",
      next_step: "继续提交表单",
      status: "waiting",
      requested_by: "agent-1",
      created_at: 1,
      updated_at: 1,
      expires_at: 10000,
      completed_at: null,
      completed_by: null,
    };
    const view = render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        handoff={handoff}
        handoffError="完成失败，请重试"
        nativeWindowSupported={false}
        onOpenNativeWindow={onOpenNativeWindow}
        onReturnControl={onReturnControl}
        onCancelHandoff={onCancelHandoff}
        onExtendHandoff={onExtendHandoff}
      />,
    );
    const card = await screen.findByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "waiting");
    expect(within(card).getByText("等待你处理")).toBeInTheDocument();
    expect(within(card).getByText("请在页面完成登录")).toBeInTheDocument();
    expect(
      within(card).getByText("完成后 Agent 将继续：继续提交表单"),
    ).toBeInTheDocument();
    expect(within(card).getByRole("alert")).toHaveTextContent(
      "完成失败，请重试",
    );
    expect(
      within(card).getByRole("button", { name: "在原生窗口完成" }),
    ).toBeDisabled();

    fireEvent.click(
      within(card).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    );
    expect(onReturnControl).toHaveBeenCalledTimes(1);
    fireEvent.click(within(card).getByRole("button", { name: "延长等待" }));
    expect(onExtendHandoff).toHaveBeenCalledTimes(1);
    fireEvent.click(within(card).getByRole("button", { name: "取消交接" }));
    expect(onCancelHandoff).toHaveBeenCalledTimes(1);

    fireEvent.click(within(card).getByRole("button", { name: "关闭协作提示" }));
    expect(screen.queryByTestId("browser-handoff-card")).toBeNull();

    view.rerender(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        handoff={{
          ...handoff,
          handoff_id: "handoff-2",
          status: "human_processing",
        }}
        handoffBusy
        onOpenNativeWindow={onOpenNativeWindow}
        onReturnControl={onReturnControl}
        onCancelHandoff={onCancelHandoff}
        onExtendHandoff={onExtendHandoff}
      />,
    );
    const nextCard = await screen.findByTestId("browser-handoff-card");
    expect(nextCard).toHaveAttribute("data-handoff-status", "human_processing");
    expect(
      within(nextCard).getByText("你正在处理，完成后交还 Agent"),
    ).toBeInTheDocument();
    expect(
      within(nextCard).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    ).toBeDisabled();
  });

  it("shows the legacy waiting_human card when no handoff object is present", async () => {
    installBridge();
    mockWebviewCreate();
    render(
      <DesktopBrowserSurface
        sessionId="session-1"
        spaceId="space-1"
        initialUrl="about:blank"
        legacyWaiting
        onOpenNativeWindow={vi.fn()}
        onReturnControl={vi.fn()}
      />,
    );
    const card = await screen.findByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "");
    expect(
      within(card).getByText("需要人工完成验证或登录"),
    ).toBeInTheDocument();
    expect(within(card).queryByRole("button", { name: "取消交接" })).toBeNull();
  });
});
