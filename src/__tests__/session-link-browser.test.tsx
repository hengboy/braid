import type {
  BrowserAction,
  BrowserNetworkResponse,
  BrowserPolicy,
  BrowserRuntimeStatusResponse,
  BrowserSession,
  BrowserSpace,
  BrowserSubagentRun,
  ControlLease,
} from "@braid/protocol-ts";
import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createFakeClient,
  hostDescriptor,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  thread,
} from "./support/app-flow-harness";

type RecordedCall = {
  method: string;
  path: string;
  body: unknown;
};

const CAPABILITIES = {
  supports_browser: true,
  browser_engine: "chromium",
  supports_native_browser_window: true,
  supports_browser_screencast: true,
  supports_browser_downloads: true,
  supports_browser_devtools: false,
  supports_cft_download: true,
};

const EMPTY_POLICY: BrowserPolicy = {
  default_read: "allow",
  default_execute: "ask",
  default_download: "ask",
  default_upload: "ask",
  allow_script_evaluation: false,
  trusted_dev_origins: [],
  allowed_origins: [],
  blocked_origins: [],
  allowed_localhost_ports: [],
  rules: [],
  updated_at: 1,
};

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

function spaceFixture(overrides: Partial<BrowserSpace> = {}): BrowserSpace {
  return {
    space_id: "space-1",
    project_id: "proj-1",
    name: "Braid Space",
    profile_dir_name: "project-proj-1",
    display_mode: "headless",
    policy: EMPTY_POLICY,
    status: "active",
    browser_version: "131.0",
    pid: 42,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function sessionFixture(
  overrides: Partial<BrowserSession> = {},
): BrowserSession {
  return {
    session_id: "session-1",
    space_id: "space-1",
    thread_id: "thread-1",
    target_id: "target-1",
    url: "about:blank",
    title: "New Tab",
    status: "active",
    last_snapshot_id: null,
    favicon_url: null,
    muted: false,
    loading: false,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function leaseFixture(overrides: Partial<ControlLease> = {}): ControlLease {
  return {
    session_id: "session-1",
    lease_id: "lease-1",
    owner_kind: "human",
    owner_id: "human:local",
    fencing_token: 6,
    status: "active",
    acquired_at: 1,
    expires_at: 10,
    updated_at: 1,
    ...overrides,
  };
}

function subagentRunFixture(
  overrides: Partial<BrowserSubagentRun> = {},
): BrowserSubagentRun {
  return {
    run_id: "run-old",
    space_id: "space-1",
    session_id: "session-old",
    project_id: "proj-1",
    thread_id: "thread-1",
    parent_turn_id: null,
    actor: "human",
    task: "Inspect old agent tab",
    status: "running",
    fencing_token: 7,
    isolated_tools_only: true,
    step_count: 1,
    final_url: "https://agent.example.org/",
    untrusted_summary: null,
    host_facts: {
      visited_origins: ["https://agent.example.org"],
      blocked_origins: [],
      denied_approvals: 0,
      masked_pages: 0,
      uploads_cleared: 0,
      action_count: 1,
      final_url: "https://agent.example.org/",
      screenshot_blob_sha256s: [],
    },
    screenshot_blob_sha256s: [],
    error: null,
    created_at: 0,
    updated_at: 0,
    finished_at: null,
    ...overrides,
  };
}

function readyRuntime(): BrowserRuntimeStatusResponse {
  return {
    status: "ready",
    capabilities: CAPABILITIES,
    progress: null,
  };
}

type BrowserFetchSeed = {
  sessions?: BrowserSession[];
  leases?: Record<string, ControlLease | null>;
  subagents?: BrowserSubagentRun[];
};

function installBrowserFetch(
  space: BrowserSpace,
  seed: BrowserFetchSeed = {},
): {
  calls: RecordedCall[];
} {
  const calls: RecordedCall[] = [];
  const sessions: BrowserSession[] = [...(seed.sessions ?? [])];
  const leases: Record<string, ControlLease | null> = {
    ...(seed.leases ?? {}),
  };
  const subagents: BrowserSubagentRun[] = [...(seed.subagents ?? [])];
  const titlesByUrl: Record<string, string> = {
    "https://docs.example.org/guide": "Linked Docs",
    "https://docs.example.org/more": "More Docs",
  };

  const fetchStub = vi.fn(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const rawUrl =
        typeof input === "string"
          ? input
          : input instanceof URL
            ? input.toString()
            : input.url;
      const parsed = new URL(rawUrl);
      const method = init?.method ?? "GET";
      const path = parsed.pathname;
      const body =
        typeof init?.body === "string" ? JSON.parse(init.body) : undefined;
      calls.push({ method, path, body });

      if (method === "GET" && path === "/api/browser/runtime") {
        return jsonResponse(readyRuntime());
      }
      if (method === "GET" && path === "/api/browser/spaces") {
        return jsonResponse({
          spaces: space.project_id === "proj-1" ? [space] : [],
        });
      }
      if (
        method === "POST" &&
        (path === "/api/browser/spaces" ||
          path === "/api/browser/spaces/ensure")
      ) {
        return jsonResponse({ space });
      }
      if (method === "GET" && path === "/api/browser/sessions") {
        return jsonResponse({ sessions });
      }
      if (method === "POST" && path === "/api/browser/sessions") {
        const request = body as {
          space_id?: string;
          thread_id?: string | null;
        };
        const created = sessionFixture({
          session_id: `session-${sessions.length + 1}`,
          space_id: request.space_id ?? space.space_id,
          thread_id: request.thread_id ?? null,
          url: "about:blank",
          title: "New Tab",
        });
        sessions.push(created);
        return jsonResponse({ session: created });
      }
      const navigateMatch =
        /^\/api\/browser\/sessions\/([^/]+)\/(navigate|back|forward|reload|stop)$/.exec(
          path,
        );
      if (method === "POST" && navigateMatch) {
        const sessionId = decodeURIComponent(navigateMatch[1] ?? "");
        const action = navigateMatch[2];
        if (action === "stop") {
          return jsonResponse(undefined, 204);
        }
        const current = sessions.find(
          (session) => session.session_id === sessionId,
        );
        if (!current) {
          return jsonResponse({ code: "not_found", message: sessionId }, 404);
        }
        const nextUrl =
          action === "navigate" &&
          typeof (body as { url?: string })?.url === "string"
            ? (body as { url: string }).url
            : current.url;
        const updated: BrowserSession = {
          ...current,
          url: nextUrl,
          title:
            action === "navigate"
              ? (titlesByUrl[nextUrl] ?? "Navigated")
              : current.title,
          updated_at: current.updated_at + 1,
        };
        const index = sessions.findIndex(
          (session) => session.session_id === sessionId,
        );
        sessions[index] = updated;
        return jsonResponse({ session: updated, snapshot: null });
      }
      const leaseReadMatch = /^\/api\/browser\/sessions\/([^/]+)\/lease$/.exec(
        path,
      );
      if (method === "GET" && leaseReadMatch) {
        const sessionId = decodeURIComponent(leaseReadMatch[1] ?? "");
        return jsonResponse({
          session_id: sessionId,
          lease: leases[sessionId] ?? null,
        });
      }
      const leaseActionMatch =
        /^\/api\/browser\/sessions\/([^/]+)\/(takeover|release-control)$/.exec(
          path,
        );
      if (method === "POST" && leaseActionMatch) {
        const sessionId = decodeURIComponent(leaseActionMatch[1] ?? "");
        const action = leaseActionMatch[2];
        const lease =
          action === "takeover"
            ? leaseFixture({ session_id: sessionId })
            : null;
        leases[sessionId] = lease;
        return jsonResponse({ session_id: sessionId, lease });
      }
      if (method === "GET" && path === "/api/browser/approvals") {
        return jsonResponse({ approvals: [] });
      }
      const historyMatch = /^\/api\/browser\/sessions\/([^/]+)\/history$/.exec(
        path,
      );
      if (method === "GET" && historyMatch) {
        return jsonResponse({
          can_go_back: false,
          can_go_forward: false,
          zoom_percent: 100,
        });
      }
      if (method === "GET" && path === "/api/browser/subagents") {
        return jsonResponse({ runs: subagents });
      }
      const downloadsMatch =
        /^\/api\/browser\/sessions\/([^/]+)\/downloads$/.exec(path);
      if (method === "GET" && downloadsMatch) {
        return jsonResponse({ downloads: [] });
      }
      const auditMatch = /^\/api\/browser\/sessions\/([^/]+)\/audit$/.exec(
        path,
      );
      if (method === "GET" && auditMatch) {
        return jsonResponse({ actions: [] as BrowserAction[] });
      }
      const networkMatch = /^\/api\/browser\/sessions\/([^/]+)\/network$/.exec(
        path,
      );
      if (method === "GET" && networkMatch) {
        const network: BrowserNetworkResponse = { entries: [], console: [] };
        return jsonResponse(network);
      }
      return jsonResponse({ code: "not_found", message: path }, 404);
    },
  );
  vi.stubGlobal("fetch", fetchStub);
  return { calls };
}

class FakeSocket {
  readyState = 0;
  binaryType = "arraybuffer";
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;

  constructor(
    readonly url: string,
    readonly protocols?: string[],
  ) {
    queueMicrotask(() => {
      this.readyState = 1;
      this.onopen?.();
    });
  }

  send(): void {}

  close(): void {
    this.readyState = 3;
    this.onclose?.();
  }
}

describe("session links open in the built-in browser", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("opens a session Markdown link in the workbench browser tab and reuses it", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const p = project();
    const seeded = thread({
      thread_id: "thread-1",
      title: "Docs thread",
      project_id: p.project_id,
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([seeded]);
    seedThread(client, seeded, {
      turns: [
        persistedTurn({
          assistant_message:
            "Read [docs](https://docs.example.org/guide) and [more](https://docs.example.org/more).",
        }),
      ],
    });
    const browserClient = client as unknown as {
      baseUrl?: string;
      wsUrl?: string;
      ptyToken?: string;
    };
    browserClient.baseUrl = "http://127.0.0.1:9000";
    browserClient.wsUrl = "ws://127.0.0.1:9000/ws/rpc";
    browserClient.ptyToken = "test-token";

    const space = spaceFixture({ project_id: p.project_id });
    const { calls } = installBrowserFetch(space);
    vi.stubGlobal("WebSocket", FakeSocket);
    const openSpy = vi.spyOn(window, "open").mockImplementation(() => null);

    let defaultPrevented = false;
    const onClick = (event: MouseEvent) => {
      defaultPrevented = event.defaultPrevented;
    };
    window.addEventListener("click", onClick);
    try {
      const beforeHref = window.location.href;
      renderApp(client);
      await openThread("Docs thread");

      const docsLink = await screen.findByRole("link", { name: "docs" });
      defaultPrevented = false;
      await user.click(docsLink);

      const panel = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      expect(
        panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
      ).toHaveLength(1);

      await waitFor(() => {
        const navigations = calls.filter(
          (call) =>
            call.method === "POST" &&
            call.path === "/api/browser/sessions/session-1/navigate",
        );
        expect(navigations).toHaveLength(1);
        expect(navigations[0]?.body).toEqual({
          url: "https://docs.example.org/guide",
        });
      });
      const createCalls = calls.filter(
        (call) =>
          call.method === "POST" && call.path === "/api/browser/sessions",
      );
      expect(createCalls).toHaveLength(1);
      expect(createCalls[0]?.body).toEqual({
        space_id: "space-1",
        thread_id: "thread-1",
        url: null,
      });
      await waitFor(() =>
        expect(
          within(
            within(
              screen.getByRole("region", { name: "Workbench panel" }),
            ).getByRole("tablist", { name: "Workbench tabs" }),
          ).getByRole("tab", { name: "Linked Docs" }),
        ).toHaveAttribute("aria-selected", "true"),
      );

      expect(defaultPrevented).toBe(true);
      expect(openSpy).not.toHaveBeenCalled();
      expect(window.location.href).toBe(beforeHref);

      const moreLink = screen.getByRole("link", { name: "more" });
      await user.click(moreLink);

      await waitFor(() => {
        const navigations = calls.filter(
          (call) =>
            call.method === "POST" &&
            call.path === "/api/browser/sessions/session-1/navigate",
        );
        expect(navigations).toHaveLength(2);
        expect(navigations[1]?.body).toEqual({
          url: "https://docs.example.org/more",
        });
      });
      const reopenedPanel = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      await waitFor(() =>
        expect(
          within(
            within(reopenedPanel).getByRole("tablist", {
              name: "Workbench tabs",
            }),
          ).getByRole("tab", { name: "More Docs" }),
        ).toHaveAttribute("aria-selected", "true"),
      );
      expect(
        reopenedPanel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
      ).toHaveLength(1);
      expect(
        calls.filter(
          (call) =>
            call.method === "POST" && call.path === "/api/browser/sessions",
        ),
      ).toHaveLength(1);
    } finally {
      window.removeEventListener("click", onClick);
    }
  });

  it("restores the reused human session after the browser panel remounts", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const p = project();
    const seeded = thread({
      thread_id: "thread-1",
      title: "Docs thread",
      project_id: p.project_id,
    });
    const other = thread({
      thread_id: "thread-2",
      title: "Other thread",
      project_id: p.project_id,
    });
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([seeded, other]);
    seedThread(client, seeded, {
      turns: [
        persistedTurn({
          assistant_message:
            "Read [docs](https://docs.example.org/guide) and [more](https://docs.example.org/more).",
        }),
      ],
    });
    seedThread(client, other);
    const browserClient = client as unknown as {
      baseUrl?: string;
      wsUrl?: string;
      ptyToken?: string;
    };
    browserClient.baseUrl = "http://127.0.0.1:9000";
    browserClient.wsUrl = "ws://127.0.0.1:9000/ws/rpc";
    browserClient.ptyToken = "test-token";

    const space = spaceFixture({ project_id: p.project_id });
    const oldAgentSession = sessionFixture({
      session_id: "session-old",
      space_id: "space-1",
      thread_id: "thread-1",
      url: "https://agent.example.org/",
      title: "Agent Task",
      status: "active",
      created_at: 0,
      updated_at: 0,
    });
    const { calls } = installBrowserFetch(space, {
      sessions: [oldAgentSession],
      leases: {
        "session-old": leaseFixture({
          session_id: "session-old",
          owner_kind: "agent",
          owner_id: "agent-1",
          status: "active",
        }),
      },
      subagents: [
        subagentRunFixture({
          run_id: "run-old",
          session_id: "session-old",
          project_id: p.project_id,
          thread_id: "thread-1",
          status: "running",
        }),
      ],
    });
    vi.stubGlobal("WebSocket", FakeSocket);
    vi.spyOn(window, "open").mockImplementation(() => null);

    renderApp(client);
    await openThread("Docs thread");

    const workbenchTab = (root: HTMLElement, name: string) =>
      within(
        within(root).getByRole("tablist", { name: "Workbench tabs" }),
      ).getByRole("tab", { name });

    await user.click(await screen.findByRole("link", { name: "docs" }));
    await waitFor(() => {
      const navigations = calls.filter(
        (call) =>
          call.method === "POST" &&
          call.path === "/api/browser/sessions/session-2/navigate",
      );
      expect(navigations).toHaveLength(1);
      expect(navigations[0]?.body).toEqual({
        url: "https://docs.example.org/guide",
      });
    });
    const firstPanel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(workbenchTab(firstPanel, "Linked Docs")).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );

    await user.click(screen.getByRole("link", { name: "more" }));
    await waitFor(() => {
      const navigations = calls.filter(
        (call) =>
          call.method === "POST" &&
          call.path === "/api/browser/sessions/session-2/navigate",
      );
      expect(navigations).toHaveLength(2);
      expect(navigations[1]?.body).toEqual({
        url: "https://docs.example.org/more",
      });
    });
    await waitFor(() =>
      expect(workbenchTab(firstPanel, "More Docs")).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    const createCalls = calls.filter(
      (call) => call.method === "POST" && call.path === "/api/browser/sessions",
    );
    expect(createCalls).toHaveLength(1);
    expect(createCalls[0]?.body).toEqual({
      space_id: "space-1",
      thread_id: "thread-1",
      url: null,
    });

    await user.click(screen.getByRole("button", { name: "Other thread" }));
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    await user.click(screen.getByRole("button", { name: "Docs thread" }));
    const remounted = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(remounted.querySelector("[data-browser-panel]")).toHaveAttribute(
        "data-browser-session-id",
        "session-2",
      ),
    );
    await waitFor(() =>
      expect(workbenchTab(remounted, "More Docs")).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    expect(
      calls.filter(
        (call) =>
          call.method === "POST" &&
          /^\/api\/browser\/sessions\/session-old\/(navigate|takeover)$/.test(
            call.path,
          ),
      ),
    ).toEqual([]);
  });
});
