import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

const electronMock = vi.hoisted(() => ({
  guests: new Map<number, unknown>(),
  partitions: new Map<string, unknown>(),
}));

vi.mock("electron", () => ({
  session: {
    fromPartition: (partition: string) => {
      let target = electronMock.partitions.get(partition);
      if (!target) {
        target = {
          setPermissionRequestHandler: () => {},
          setPermissionCheckHandler: () => {},
          on: () => {},
        };
        electronMock.partitions.set(partition, target);
      }
      return target;
    },
  },
  shell: { openExternal: vi.fn() },
  webContents: {
    fromId: (id: number) => electronMock.guests.get(id),
  },
  BrowserWindow: class {},
}));

import {
  DesktopBrowserHub,
  mapNavigationError,
  parseLoadUrlError,
  pointerTrajectory,
  scrollSteps,
} from "../browser-hub";

type DebuggerListener = (
  event: unknown,
  method: string,
  params: unknown,
) => void;

class FakeDebugger {
  private attached = false;
  private readonly listeners: DebuggerListener[] = [];
  readonly calls: Array<{ method: string; params: Record<string, unknown> }> =
    [];

  constructor(private readonly guest: FakeGuest) {}

  isAttached(): boolean {
    return this.attached;
  }

  attach(): void {
    this.attached = true;
  }

  on(event: string, listener: DebuggerListener): void {
    if (event === "message") {
      this.listeners.push(listener);
    }
  }

  emit(method: string, params: unknown): void {
    for (const listener of this.listeners) {
      listener({}, method, params);
    }
  }

  async sendCommand(
    method: string,
    params: Record<string, unknown> = {},
  ): Promise<unknown> {
    this.calls.push({ method, params });
    if (method === "Runtime.evaluate") {
      return this.evaluate(String(params.expression ?? ""));
    }
    if (method === "Input.insertText") {
      const text = String(params.text ?? "");
      this.guest.inputHistory.push(text);
      this.guest.inputValue += text;
      return {};
    }
    if (method === "Input.dispatchMouseEvent") {
      const type = String(params.type ?? "");
      if (type === "mousePressed" && this.guest.focusOnClick) {
        this.guest.focusedEditable = true;
      }
      if (type === "mouseWheel") {
        this.guest.scrollTop += Number(params.deltaY ?? 0);
      }
      return {};
    }
    return {};
  }

  private evaluate(expression: string): unknown {
    if (expression === "document.readyState") {
      return { result: { value: "complete" } };
    }
    if (expression.includes("document.documentElement")) {
      const innerWidth = Math.max(
        1,
        Math.round(this.guest.containerWidth / this.guest.zoomFactor),
      );
      const scrollWidth = Math.max(innerWidth, this.guest.pageMinWidth);
      return {
        result: {
          value: {
            clientWidth: innerWidth,
            scrollWidth,
            innerHeight: 800,
          },
        },
      };
    }
    if (expression.includes("window.innerWidth")) {
      const innerWidth = Math.max(
        1,
        Math.round(this.guest.containerWidth / this.guest.zoomFactor),
      );
      return {
        result: {
          value: { width: innerWidth, height: 800 },
        },
      };
    }
    if (expression.includes("document.querySelectorAll")) {
      return { result: { value: this.guest.snapshotData() } };
    }
    if (expression.includes("document.activeElement")) {
      return {
        result: {
          value: {
            editable: this.guest.focusedEditable,
            tag: "input",
            role: "input",
            value: this.guest.inputValue,
          },
        },
      };
    }
    if (expression.includes("scrollX")) {
      return {
        result: {
          value: { x: 0, y: Math.round(this.guest.scrollTop) },
        },
      };
    }
    if (
      expression.includes("braid-agent-overlay") ||
      expression.includes("__braidAgentOverlay")
    ) {
      return { result: { value: true } };
    }
    return { result: { value: null } };
  }
}

class FakeGuest extends EventEmitter {
  readonly id: number;
  readonly debugger: FakeDebugger;
  partition = "";
  url = "about:blank";
  title = "";
  loading = false;
  destroyed = false;
  failNextWith: { code: number; description: string } | null = null;
  focusedEditable = false;
  focusOnClick = true;
  inputValue = "";
  inputHistory: string[] = [];
  scrollTop = 0;
  containerWidth = 1043;
  pageMinWidth = 0;
  zoomFactor = 1;
  readonly navigationHistory = {
    canGoBack: () => false,
    canGoForward: () => false,
    goBack: () => {},
    goForward: () => {},
  };

  constructor(id: number) {
    super();
    this.id = id;
    this.debugger = new FakeDebugger(this);
  }

  isDestroyed(): boolean {
    return this.destroyed;
  }

  getType(): string {
    return "webview";
  }

  loadURL(url: string): Promise<void> {
    this.loading = true;
    this.emit("did-start-loading");
    const failure = this.failNextWith;
    this.failNextWith = null;
    if (failure) {
      this.url = "chrome-error://chromewebdata/";
      this.title = url;
      this.loading = false;
      this.emit(
        "did-fail-load",
        {},
        failure.code,
        failure.description,
        url,
        true,
      );
      this.emit("did-stop-loading");
      return Promise.reject(
        new Error(`${failure.description} (${failure.code}) loading '${url}'`),
      );
    }
    this.url = url;
    this.title = "Example Page";
    this.loading = false;
    this.emit("did-finish-load");
    this.emit("did-stop-loading");
    return Promise.resolve();
  }

  getURL(): string {
    return this.url;
  }

  getTitle(): string {
    return this.title;
  }

  isLoading(): boolean {
    return this.loading;
  }

  setWindowOpenHandler(): void {}

  setZoomFactor(factor: number): void {
    this.zoomFactor = factor;
  }

  getZoomFactor(): number {
    return this.zoomFactor;
  }

  setAudioMuted(): void {}

  setUserAgent(): void {}

  stop(): void {}

  reload(): void {}

  close(): void {}

  findInPage(): void {}

  stopFindInPage(): void {}

  capturePage(): Promise<{
    getSize: () => { width: number; height: number };
    toPNG: () => Buffer;
  }> {
    return Promise.resolve({
      getSize: () => ({ width: 800, height: 600 }),
      toPNG: () => Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]),
    });
  }

  snapshotData(): {
    url: string;
    title: string;
    ready_state: string;
    text: string;
    nodes: Array<Record<string, unknown>>;
  } {
    return {
      url: this.url,
      title: this.title,
      ready_state: "complete",
      text: `Example body text with input value ${this.inputValue}`,
      nodes: [
        {
          ref: "e1",
          tag: "input",
          role: "textbox",
          name: "Search the web",
          value: this.inputValue || null,
          url: null,
          x: 100,
          y: 100,
          width: 200,
          height: 40,
          visible: true,
          interactive: true,
          disabled: false,
        },
        {
          ref: "e2",
          tag: "a",
          role: "link",
          name: "https://example.test/doodle",
          value: null,
          url: "https://example.test/doodle",
          x: 200,
          y: 200,
          width: 60,
          height: 30,
          visible: true,
          interactive: true,
          disabled: false,
        },
      ],
    };
  }
}

type HubRig = {
  hub: DesktopBrowserHub;
  guest: FakeGuest;
};

const tempDirs: string[] = [];

async function createRig(): Promise<HubRig> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "braid-browser-hub-"));
  tempDirs.push(dir);
  const handlers = new Map<string, (...args: unknown[]) => void>();
  const fakeWindow = {
    webContents: {
      on: (event: string, listener: (...args: unknown[]) => void) => {
        handlers.set(event, listener);
      },
      send: vi.fn(),
    },
    on: (event: string, listener: (...args: unknown[]) => void) => {
      handlers.set(`window:${event}`, listener);
    },
    isDestroyed: () => false,
  };
  const hub = new DesktopBrowserHub({
    statePath: path.join(dir, "browser-state.json"),
    downloadsDir: path.join(dir, "downloads"),
    getWindow: () => fakeWindow as never,
  });
  hub.installWebviewPolicy(fakeWindow as never);
  await hub.call("ensureSpace", {
    space: {
      space_id: "space-1",
      name: "Browser",
      profile_dir_name: "profile-1",
      display_mode: "headful",
    },
  });
  const prepared = (await hub.call("prepareSurface", {
    sessionId: "session-1",
    space_id: "space-1",
    url: "https://example.test/page",
    threadId: "thread-1",
  })) as { partition: string; markerUrl: string };
  const guest = new FakeGuest(101);
  guest.partition = prepared.partition;
  electronMock.guests.set(guest.id, guest);
  const attachEvent = { preventDefault: vi.fn() };
  handlers.get("will-attach-webview")?.(
    attachEvent,
    { partition: prepared.partition },
    { src: prepared.markerUrl },
  );
  handlers.get("did-attach-webview")?.({}, guest);
  await hub.call("registerGuest", {
    sessionId: "session-1",
    webContentsId: guest.id,
    initialUrl: "https://example.test/page",
  });
  return { hub, guest };
}

afterEach(() => {
  vi.useRealTimers();
  electronMock.guests.clear();
  electronMock.partitions.clear();
  for (const dir of tempDirs.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("browser-hub navigation error helpers", () => {
  it("classifies DNS, timeout, certificate, offline, blocked and reset failures", () => {
    expect(
      mapNavigationError(-105, "ERR_NAME_NOT_RESOLVED", "https://a.test").kind,
    ).toBe("dns_failed");
    expect(
      mapNavigationError(-118, "ERR_CONNECTION_TIMED_OUT", "https://a.test")
        .kind,
    ).toBe("timed_out");
    expect(
      mapNavigationError(-201, "ERR_CERT_DATE_INVALID", "https://a.test").kind,
    ).toBe("cert_invalid");
    expect(
      mapNavigationError(-106, "ERR_INTERNET_DISCONNECTED", "https://a.test")
        .kind,
    ).toBe("offline");
    expect(
      mapNavigationError(-27, "ERR_BLOCKED_BY_RESPONSE", "https://a.test").kind,
    ).toBe("blocked");
    expect(
      mapNavigationError(-101, "ERR_CONNECTION_RESET", "https://a.test").kind,
    ).toBe("connection_reset");
    const error = mapNavigationError(
      -105,
      "ERR_NAME_NOT_RESOLVED",
      "https://a.test",
    );
    expect(error.error_code).toBe("ERR_NAME_NOT_RESOLVED");
    expect(error.message).toContain("ERR_NAME_NOT_RESOLVED");
    expect(error.message).toContain("-105");
    expect(error.auto_retry_eligible).toBe(true);
  });

  it("parses Electron loadURL rejection errors", () => {
    const parsed = parseLoadUrlError(
      new Error(
        "net::ERR_PROXY_CONNECTION_FAILED (-130) loading 'https://a.test'",
      ),
      "https://a.test",
    );
    expect(parsed.error_code).toBe("ERR_PROXY_CONNECTION_FAILED");
    expect(parsed.url).toBe("https://a.test");
    expect(parsed.message).toContain("-130");
  });

  it("builds an eased pointer trajectory and smooth scroll steps that sum to the delta", () => {
    const path = pointerTrajectory(0, 0, 100, 50, 10);
    expect(path).toHaveLength(10);
    expect(path[path.length - 1]).toEqual({ x: 100, y: 50 });
    const deltaX = path.map((point) => point.x);
    expect(deltaX[0]).toBeLessThan(10);
    expect(deltaX[4]).toBeGreaterThan(40);
    const steps = scrollSteps(600, 8);
    expect(steps).toHaveLength(8);
    expect(steps.reduce((sum, part) => sum + part, 0)).toBeCloseTo(600, 5);
    expect(Math.abs(steps[0])).toBeLessThan(Math.abs(steps[3]));
  });
});

describe("DesktopBrowserHub Electron bridge behavior", () => {
  it("awaits navigation and reports a structured navigation_error plus readable error snapshot", async () => {
    const { hub, guest } = await createRig();
    guest.failNextWith = { code: -105, description: "ERR_NAME_NOT_RESOLVED" };
    const response = (await hub.call("navigate", {
      sessionId: "session-1",
      request: { url: "https://www.google.com/search?q=放假" },
    })) as {
      session: { url: string; title: string; loading: boolean };
      navigation_error: {
        kind: string;
        error_code: string;
        url: string;
        message: string;
      } | null;
    };
    expect(response.navigation_error).not.toBeNull();
    expect(response.navigation_error?.kind).toBe("dns_failed");
    expect(response.navigation_error?.error_code).toBe("ERR_NAME_NOT_RESOLVED");
    expect(response.navigation_error?.url).toBe(
      "https://www.google.com/search?q=放假",
    );
    expect(response.session.url).toBe("https://www.google.com/search?q=放假");
    expect(response.session.title).toContain("Navigation failed:");
    expect(response.session.loading).toBe(false);

    const snapshotResult = (await hub.call("snapshot", {
      sessionId: "session-1",
    })) as {
      snapshot: {
        url: string;
        title: string;
        nodes: unknown[];
        text_excerpt: string;
      };
    };
    expect(snapshotResult.snapshot.title).toBe(
      "Navigation failed: ERR_NAME_NOT_RESOLVED",
    );
    expect(snapshotResult.snapshot.nodes).toHaveLength(0);
    expect(snapshotResult.snapshot.text_excerpt).toContain("dns_failed");
    expect(snapshotResult.snapshot.text_excerpt).toContain(
      "ERR_NAME_NOT_RESOLVED",
    );

    await expect(
      hub.call("screenshot", { sessionId: "session-1" }),
    ).rejects.toThrow(/navigation failed|Navigation failed/i);
  });

  it("returns a stable snapshot after load with input values and incremented generation", async () => {
    const { hub, guest } = await createRig();
    const first = (await hub.call("snapshot", { sessionId: "session-1" })) as {
      snapshot: {
        generation: number;
        nodes: Array<{ ref: string; value: string | null; name: string }>;
        title: string;
      };
    };
    expect(first.snapshot.title).toBe("Example Page");
    expect(first.snapshot.nodes[0]?.value).toBeNull();
    expect(first.snapshot.nodes[1]?.name).toContain("example.test/doodle");
    guest.inputValue = "美国圣诞节";
    const second = (await hub.call("snapshot", {
      sessionId: "session-1",
    })) as {
      snapshot: {
        generation: number;
        nodes: Array<{ ref: string; value: string | null; name: string }>;
      };
    };
    expect(second.snapshot.generation).toBe(first.snapshot.generation + 1);
    expect(second.snapshot.nodes[0]?.value).toBe("美国圣诞节");

    guest.destroyed = true;
    await expect(
      hub.call("snapshot", { sessionId: "session-1" }),
    ).rejects.toThrow(/not mounted yet|remounts/);
  }, 15_000);

  it("simulates pointer trajectory, click ripple and reports settled state", async () => {
    const { hub, guest } = await createRig();
    const token = 1;
    const response = (await hub.call("act", {
      sessionId: "session-1",
      request: {
        kind: "click",
        x: 100,
        y: 100,
        wait_ms: 400,
      },
    })) as {
      action: { host_facts: { facts: string[] } };
      effects: { url: string; title: string; settled: boolean };
      session: { url: string; title: string };
    };
    expect(response.action.host_facts.facts).toContain("clicked at 100,100");
    expect(response.effects.settled).toBe(true);
    expect(response.effects.url).toBe("https://example.test/page");
    expect(response.session.title).toBe("Example Page");
    const mouseCalls = guest.debugger.calls.filter(
      (call) => call.method === "Input.dispatchMouseEvent",
    );
    const moves = mouseCalls.filter(
      (call) => call.params.type === "mouseMoved",
    );
    expect(moves.length).toBeGreaterThanOrEqual(10);
    const pressIndex = mouseCalls.findIndex(
      (call) => call.params.type === "mousePressed",
    );
    const lastMoveIndex = mouseCalls
      .map((call) => call.params.type)
      .lastIndexOf("mouseMoved");
    expect(lastMoveIndex).toBeLessThan(pressIndex);
    const overlayCalls = guest.debugger.calls
      .filter(
        (call) =>
          call.method === "Runtime.evaluate" &&
          String(call.params.expression).includes("__braidAgentOverlay"),
      )
      .map((call) => String(call.params.expression));
    expect(
      overlayCalls.some((expr) => expr.includes("api.moveTo(100, 100")),
    ).toBe(true);
    expect(
      overlayCalls.some((expr) => expr.includes("api.click(100, 100")),
    ).toBe(true);
    expect(token).toBe(1);
  });

  it("refuses typing into a non-editable target and types character by character after click focus", async () => {
    const { hub, guest } = await createRig();
    await expect(
      hub.call("act", {
        sessionId: "session-1",
        request: { kind: "type", text: "abc", wait_ms: 300 },
      }),
    ).rejects.toThrow(/not editable/);

    await hub.call("act", {
      sessionId: "session-1",
      request: { kind: "click", ref: "e1", wait_ms: 300 },
    });
    expect(guest.focusedEditable).toBe(true);
    const typed = (await hub.call("act", {
      sessionId: "session-1",
      request: { kind: "type", text: "abc", wait_ms: 300 },
    })) as { action: { host_facts: { facts: string[] } } };
    expect(guest.inputHistory).toEqual(["a", "b", "c"]);
    expect(guest.inputValue).toBe("abc");
    expect(typed.action.host_facts.facts[0]).toContain("typed 3 characters");
  });

  it("accepts key as an alias for press and sends Enter key down/up with carriage return text", async () => {
    const { hub, guest } = await createRig();
    const response = (await hub.call("act", {
      sessionId: "session-1",
      request: { kind: "key", key: "Enter", wait_ms: 300 },
    })) as { action: { host_facts: { facts: string[] } } };
    expect(response.action.host_facts.facts).toContain("pressed Enter");
    const keyEvents = guest.debugger.calls.filter(
      (call) => call.method === "Input.dispatchKeyEvent",
    );
    expect(keyEvents).toHaveLength(2);
    expect(keyEvents[0]?.params.type).toBe("keyDown");
    expect(keyEvents[0]?.params.text).toBe("\r");
    expect(keyEvents[1]?.params.type).toBe("keyUp");
  });

  it("scrolls smoothly with wheel steps and reports the resulting scroll position", async () => {
    const { hub, guest } = await createRig();
    const response = (await hub.call("act", {
      sessionId: "session-1",
      request: { kind: "scroll", x: 600, y: 600, delta_y: 600 },
    })) as {
      action: { host_facts: { facts: string[] } };
      effects: { settled: boolean };
    };
    const wheelCalls = guest.debugger.calls.filter(
      (call) =>
        call.method === "Input.dispatchMouseEvent" &&
        call.params.type === "mouseWheel",
    );
    expect(wheelCalls).toHaveLength(8);
    const total = wheelCalls.reduce(
      (sum, call) => sum + Number(call.params.deltaY ?? 0),
      0,
    );
    expect(total).toBeCloseTo(600, 3);
    expect(guest.scrollTop).toBeCloseTo(600, 3);
    expect(response.action.host_facts.facts[0]).toContain(
      "scrolled page from (0,0) to (0,600)",
    );
    expect(response.effects.settled).toBe(true);
  });

  it("captures network responses, failed requests and console messages for browser_network", async () => {
    const { hub, guest } = await createRig();
    await hub.call("snapshot", { sessionId: "session-1" });
    guest.debugger.emit("Network.requestWillBeSent", {
      requestId: "req-1",
      type: "Document",
      request: { url: "https://example.test/page", method: "GET" },
    });
    guest.debugger.emit("Network.responseReceived", {
      requestId: "req-1",
      type: "Document",
      response: {
        url: "https://example.test/page",
        status: 200,
        statusText: "OK",
        mimeType: "text/html",
      },
    });
    guest.debugger.emit("Network.requestWillBeSent", {
      requestId: "req-2",
      type: "XHR",
      request: { url: "https://example.test/api", method: "POST" },
    });
    guest.debugger.emit("Network.loadingFailed", {
      requestId: "req-2",
      type: "XHR",
      errorText: "net::ERR_CONNECTION_REFUSED",
    });
    guest.debugger.emit("Runtime.consoleAPICalled", {
      type: "error",
      args: [{ value: "TypeError: boom" }],
    });
    guest.debugger.emit("Log.entryAdded", {
      entry: {
        level: "warning",
        text: "deprecated API",
        url: "https://example.test/page",
        lineNumber: 12,
      },
    });

    const network = (await hub.call("network", {
      sessionId: "session-1",
    })) as {
      entries: Array<{
        request_id: string;
        status: number | null;
        failed: boolean;
        failure_reason: string | null;
        url: string;
      }>;
      console: Array<{ level: string; text: string }>;
    };
    expect(network.entries).toHaveLength(2);
    expect(network.entries[0]?.status).toBe(200);
    expect(network.entries[1]?.failed).toBe(true);
    expect(network.entries[1]?.failure_reason).toContain(
      "ERR_CONNECTION_REFUSED",
    );
    expect(network.entries[1]?.url).toBe("https://example.test/api");
    expect(network.console.map((entry) => entry.level)).toEqual([
      "error",
      "warning",
    ]);
    expect(network.console[0]?.text).toContain("TypeError: boom");

    const events = (await hub.call("events", { since: 0 })) as {
      events: Array<{ type: string; entry?: { request_id?: string } }>;
    };
    const types = events.events.map((event) => event.type);
    expect(types).toContain("network_entry");
    expect(types).toContain("console_entry");
  });
});

describe("DesktopBrowserHub adaptive viewport and resolution", () => {
  it("auto-fits a wide fixed-width target page to the panel width on open and after resize", async () => {
    const { hub, guest } = await createRig();
    guest.pageMinWidth = 1600;
    await hub.call("navigate", {
      sessionId: "session-1",
      request: { url: "https://example.test/wide-page" },
    });
    expect(guest.zoomFactor).toBeLessThan(1);
    expect(guest.zoomFactor).toBeCloseTo(1043 / 1600, 2);

    guest.containerWidth = 700;
    await hub.call("syncViewport", {
      sessionId: "session-1",
      width: 700,
      height: 900,
      fitWidth: false,
    });
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(guest.zoomFactor).toBeCloseTo(700 / 1600, 2);
  });

  it("keeps responsive pages at 100% and honors explicit manual zoom", async () => {
    const { hub, guest } = await createRig();
    await hub.call("navigate", {
      sessionId: "session-1",
      request: { url: "https://example.test/responsive" },
    });
    expect(guest.zoomFactor).toBeCloseTo(1, 3);

    guest.pageMinWidth = 1600;
    await hub.call("navigate", {
      sessionId: "session-1",
      request: { url: "https://example.test/wide" },
    });
    expect(guest.zoomFactor).toBeLessThan(1);

    await hub.call("setZoom", { sessionId: "session-1", percent: 150 });
    expect(guest.zoomFactor).toBeCloseTo(1.5, 3);
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(guest.zoomFactor).toBeCloseTo(1.5, 3);

    await hub.call("setZoom", { sessionId: "session-1", percent: 100 });
    await new Promise((resolve) => setTimeout(resolve, 500));
    expect(guest.zoomFactor).toBeLessThan(1);
  });
});
