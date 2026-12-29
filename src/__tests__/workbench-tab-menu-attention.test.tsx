import { BrowserClient } from "@braid/client-runtime";
import type {
  BrowserApproval,
  BrowserHandoff,
  BrowserSession,
  BrowserSpace,
  EventEnvelope,
} from "@braid/protocol-ts";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  chooseLabelledOption,
  createFakeClient,
  hostDescriptor,
  openThread,
  persistedTurn,
  project,
  renderApp,
  seedThread,
  thread,
} from "./support/app-flow-harness";

vi.mock("../features/browser", async () => {
  const { createElement } = await import("react");
  const { SiteFavicon } = await import("../features/browser/SiteFavicon");
  const { BrowserInlineNotice } = await import(
    "../features/browser/BrowserInlineNotice"
  );
  return {
    SiteFavicon,
    BrowserInlineNotice,
    BrowserPanel: ({
      sessionId,
      openUrlRequest,
      onSessionResolved,
    }: {
      sessionId?: string | null;
      openUrlRequest?: { id: number; url: string; tabId?: string } | null;
      onSessionResolved?: (session: {
        session_id: string;
        space_id: string;
        thread_id: string | null;
        target_id: string | null;
        url: string;
        title: string;
        favicon_url: string | null;
        muted: boolean;
        loading: boolean;
        status: "active";
        last_snapshot_id: string | null;
        created_at: number;
        updated_at: number;
      }) => void;
    }) =>
      createElement(
        "div",
        {
          "data-testid": "browser-panel-stub",
          "data-session-id": sessionId ?? "",
          "data-session-pending": sessionId === null ? "true" : "false",
          "data-open-url": openUrlRequest?.url ?? "",
          "data-open-request-id": openUrlRequest?.id ?? "",
        },
        createElement(
          "button",
          {
            type: "button",
            onClick: () =>
              onSessionResolved?.({
                session_id: "session-from-first-thread",
                space_id: "space-1",
                thread_id: "thread-1",
                target_id: null,
                url: "https://one.example.com",
                title: "Resolved Page",
                favicon_url: null,
                muted: false,
                loading: false,
                status: "active",
                last_snapshot_id: null,
                created_at: 1,
                updated_at: 1,
              }),
          },
          "resolve pending session",
        ),
      ),
  };
});

function browserSession(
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

function browserSpace(overrides: Partial<BrowserSpace> = {}): BrowserSpace {
  return {
    space_id: "space-1",
    project_id: "proj-1",
    name: "Braid",
    profile_dir_name: "project-proj-1",
    display_mode: "headful",
    policy: {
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
    },
    status: "active",
    browser_version: "131.0",
    pid: 42,
    created_at: 1,
    updated_at: 1,
    ...overrides,
  };
}

function browserApproval(
  overrides: Partial<BrowserApproval> = {},
): BrowserApproval {
  return {
    approval_id: "browser-approval-1",
    session_id: "session-1",
    thread_id: null,
    turn_id: null,
    action_kind: "download_file",
    target_origin: "https://files.example.org",
    payload_summary: null,
    status: "pending",
    decided_by: null,
    created_at: 1,
    decided_at: null,
    ...overrides,
  };
}

function browserHandoff(
  overrides: Partial<BrowserHandoff> = {},
): BrowserHandoff {
  return {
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
    ...overrides,
  };
}

function expectNoLegacyAttentionText() {
  for (const text of [
    "Agent is working in the browser",
    "Browser is working in the background.",
    "Browser approval needed",
    "Browser needs you",
    "Browser is waiting for you to sign in or take over.",
  ]) {
    expect(screen.queryByText(text)).toBeNull();
  }
}

function eventEmitter(client: ReturnType<typeof createFakeClient>) {
  let seq = 100;
  return (event: EventEnvelope["event"]) => {
    act(() => {
      client.emit({
        seq: seq++,
        stream_id: client.hostId,
        event,
      });
    });
  };
}

function installDesktopBrowserBridge() {
  const listeners = new Set<(message: unknown) => void>();
  const original = window.braidDesktop;
  window.braidDesktop = {
    ...(window.braidDesktop ?? {}),
    browser: {
      call: vi.fn(async () => null),
      onEvent: vi.fn((listener: (message: unknown) => void) => {
        listeners.add(listener);
        return () => {
          listeners.delete(listener);
        };
      }),
    },
  } as typeof window.braidDesktop;
  return {
    emit(message: unknown) {
      for (const listener of [...listeners]) {
        listener(message);
      }
    },
    restore() {
      window.braidDesktop = original;
    },
  };
}

describe("generic workbench tab menu", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  it("removes the permanent Browser button from the sidebar toolbar", async () => {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);

    renderApp(client);

    const toolbar = await screen.findByTestId("sidebar-toolbar");
    expect(
      within(toolbar).getByRole("button", { name: "New Thread" }),
    ).toBeInTheDocument();
    expect(
      within(toolbar).queryByRole("button", { name: /browser/i }),
    ).toBeNull();
  });

  it("closed thread opens Browser/Files/Review from the context panel and the open panel owns the + menu", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([thread()]);
    seedThread(client, {}, { turns: [persistedTurn()] });

    renderApp(client);
    await openThread("Auth refactor");

    const workspace = screen.getByRole("region", {
      name: "Thread workspace",
    });
    // The thread top bar no longer carries its own workbench + trigger.
    expect(
      within(workspace).queryByRole("button", { name: "New workbench tab" }),
    ).toBeNull();
    const shortcuts = screen.getByTestId("session-context-shortcuts");

    // Choosing Files from the context panel opens the panel with the Files tab active.
    await user.click(within(shortcuts).getByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // The context panel yields; only the open panel's own tab-bar trigger remains.
    const openTriggers = screen.getAllByRole("button", {
      name: "New workbench tab",
    });
    expect(openTriggers).toHaveLength(1);
    expect(panel).toContainElement(openTriggers[0] ?? null);

    // The open panel's + menu opens Review and Browser without closing tabs.
    await user.click(
      within(panel).getByRole("button", { name: "New workbench tab" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Review" }));
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      within(panel).getByRole("tab", { name: "Files" }),
    ).toBeInTheDocument();

    await user.click(
      within(panel).getByRole("button", { name: "New workbench tab" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Browser" }));
    expect(
      panel.querySelector('[data-workbench-tab-kind="browser"]'),
    ).not.toBeNull();
    expect(await screen.findByTestId("browser-panel-stub")).toBeInTheDocument();

    // The context panel Changes row still focuses the open Review tab.
    await user.click(screen.getByTestId("session-context-changes-open"));
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("draft header omits Workbench and Files controls", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);

    const workspace = screen.getByRole("region", {
      name: "Thread workspace",
    });
    const newThread = within(workspace).getByText("New thread");
    const header = newThread.parentElement as HTMLElement;
    expect(
      within(header).queryByRole("button", { name: "New workbench tab" }),
    ).toBeNull();
    expect(within(header).queryByRole("button", { name: "Files" })).toBeNull();
    expect(screen.queryByText("Workbench")).toBeNull();
  });
});

describe("pending browser link requests", () => {
  it("keeps each pending session link request on its own dynamic tab", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const p = project();
    const alpha = thread({
      thread_id: "thread-1",
      title: "Alpha",
      project_id: p.project_id,
    });
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([alpha]);
    seedThread(client, alpha, {
      turns: [
        persistedTurn({
          assistant_message:
            "Read [first](https://one.example.org/a) and [second](https://two.example.org/b).",
        }),
      ],
    });
    renderApp(client);
    await openThread("Alpha");
    const stubs = () =>
      Array.from(
        document.querySelectorAll('[data-testid="browser-panel-stub"]'),
      ) as HTMLElement[];

    await user.click(await screen.findByRole("link", { name: "first" }));
    await waitFor(() => expect(stubs()).toHaveLength(1));
    expect(stubs()[0]).toHaveAttribute(
      "data-open-url",
      "https://one.example.org/a",
    );

    await user.click(screen.getByRole("link", { name: "second" }));
    await waitFor(() => expect(stubs()).toHaveLength(2));
    expect(stubs().map((stub) => stub.getAttribute("data-open-url"))).toEqual([
      "https://one.example.org/a",
      "https://two.example.org/b",
    ]);
  });
});

describe("inline browser notices and non-stealing opens", () => {
  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function setupTwoThreads() {
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const p = project();
    const alpha = thread({
      thread_id: "thread-1",
      title: "Alpha",
      project_id: p.project_id,
    });
    const beta = thread({
      thread_id: "thread-2",
      title: "Beta",
      project_id: p.project_id,
    });
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([alpha, beta]);
    seedThread(client, alpha, { turns: [persistedTurn()] });
    seedThread(client, beta, { turns: [persistedTurn()] });
    return { client, emit: eventEmitter(client) };
  }

  function enableBrowserClient(
    client: ReturnType<typeof createFakeClient>,
  ): ReturnType<typeof vi.spyOn> {
    const browserClient = client as unknown as {
      baseUrl?: string;
      wsUrl?: string;
      ptyToken?: string;
    };
    browserClient.baseUrl = "http://127.0.0.1:9000";
    browserClient.wsUrl = "ws://127.0.0.1:9000/ws/rpc";
    browserClient.ptyToken = "test-token";
    return vi
      .spyOn(BrowserClient.prototype, "closeSession")
      .mockResolvedValue(undefined);
  }

  it("scopes inline approvals to the matching thread after a late session thread_id arrives", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_approval_requested",
      approval: browserApproval({
        session_id: "session-browser-2",
        thread_id: null,
        action_kind: "download_file",
        target_origin: "https://files.example.org",
      }),
    });
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    // The later session update attaches the pending approval to Beta only.
    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-browser-2",
        thread_id: "thread-2",
        title: "Files tab",
      }),
    });
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    await openThread("Beta");
    const notice = screen.getByTestId("browser-inline-notice");
    expect(notice).toHaveAttribute("data-browser-inline-notice", "approval");
    expect(notice).toHaveAttribute("data-session-id", "session-browser-2");
    expect(
      notice.querySelector("[data-browser-approval-id='browser-approval-1']"),
    ).not.toBeNull();
    expect(screen.getByText("浏览器操作审批")).toBeInTheDocument();
    expect(screen.getByText("文件下载")).toBeInTheDocument();
    expect(screen.getByText("https://files.example.org")).toBeInTheDocument();
    expectNoLegacyAttentionText();

    await user.click(screen.getByRole("button", { name: "打开浏览器" }));
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute(
        "data-session-id",
        "session-browser-2",
      ),
    );
    const panel = screen.getByRole("region", { name: "Workbench panel" });
    expect(
      within(panel).getByTestId("browser-tab-attention"),
    ).toBeInTheDocument();

    emit({
      type: "browser_approval_resolved",
      approval: browserApproval({
        session_id: "session-browser-2",
        thread_id: "thread-2",
        status: "approved",
      }),
    });
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(panel).queryByTestId("browser-tab-attention"),
      ).not.toBeInTheDocument(),
    );
  });

  it("renders a waiting handoff inline, focuses the exact session, and clears it on close", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        title: "Checkout login",
        url: "https://shop.example.org/login",
        status: "waiting_human",
        handoff: browserHandoff({
          session_id: "session-wait",
          thread_id: "thread-1",
        }),
      }),
    });
    const notice = await screen.findByTestId("browser-inline-notice");
    expect(notice).toHaveAttribute("data-browser-inline-notice", "handoff");
    expect(notice).toHaveAttribute("data-session-id", "session-wait");
    const card = within(notice).getByTestId("browser-handoff-card");
    expect(card).toHaveAttribute("data-handoff-status", "waiting");
    expect(within(card).getByText("等待你处理")).toBeInTheDocument();
    expect(within(card).getByText("请在页面完成登录")).toBeInTheDocument();
    expect(
      within(card).getByText("完成后 Agent 将继续：继续提交表单"),
    ).toBeInTheDocument();
    expect(
      within(card).getByRole("button", { name: "打开浏览器处理" }),
    ).toBeInTheDocument();
    expect(
      within(card).getByRole("button", { name: "已完成，交还 Agent 继续" }),
    ).toBeInTheDocument();
    expect(
      within(card).getByRole("button", { name: "延长等待" }),
    ).toBeInTheDocument();
    expect(
      within(card).getByRole("button", { name: "取消交接" }),
    ).toBeInTheDocument();
    expect(
      within(card).queryByRole("button", { name: "在原生窗口完成" }),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    await user.click(
      within(card).getByRole("button", { name: "打开浏览器处理" }),
    );
    const waitingPanel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-wait",
      ),
    );
    expect(
      within(waitingPanel).getByTestId("browser-tab-attention"),
    ).toBeInTheDocument();

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        status: "closed",
      }),
    });
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    await waitFor(() =>
      expect(
        within(waitingPanel).queryByTestId("browser-tab-attention"),
      ).not.toBeInTheDocument(),
    );
  });

  it("clears an inline waiting notice when the session leaves waiting_human", async () => {
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        title: "Checkout login",
        status: "waiting_human",
      }),
    });
    const notice = await screen.findByTestId("browser-inline-notice");
    expect(within(notice).getByTestId("browser-handoff-card")).toHaveAttribute(
      "data-handoff-status",
      "",
    );
    expect(
      within(notice).getByText("需要人工完成验证或登录"),
    ).toBeInTheDocument();
    expect(
      within(notice).queryByRole("button", { name: "取消交接" }),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        title: "Checkout",
        url: "https://shop.example.org/checkout",
        status: "active",
      }),
    });
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
  });

  it("keeps per-thread dynamic browser tabs bound to their own resolved session", async () => {
    const user = userEvent.setup();
    const { client } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    await user.click(screen.getByTestId("session-context-shortcut-browser"));
    const alphaStub = await screen.findByTestId("browser-panel-stub");
    expect(alphaStub).toHaveAttribute("data-session-id", "");
    expect(alphaStub).toHaveAttribute("data-session-pending", "true");
    await user.click(
      within(alphaStub).getByRole("button", {
        name: "resolve pending session",
      }),
    );
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-from-first-thread",
      ),
    );
    const alphaPanel = screen.getByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(alphaPanel).getByRole("tab", { name: "Resolved Page" }),
    ).toHaveAttribute("aria-selected", "true");

    await openThread("Beta");
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    await user.click(screen.getByTestId("session-context-shortcut-browser"));
    const betaStub = await screen.findByTestId("browser-panel-stub");
    expect(betaStub).toHaveAttribute("data-session-id", "");
    expect(betaStub).toHaveAttribute("data-session-pending", "true");
    const betaPanel = screen.getByRole("region", {
      name: "Workbench panel",
    });
    expect(
      within(betaPanel).getByRole("tab", { name: "Browser · braid" }),
    ).toHaveAttribute("aria-selected", "true");

    await openThread("Alpha");
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-from-first-thread",
      ),
    );
  });

  it("keeps an agent-controlled browser tab mounted hidden across conversation switches", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent-live",
        thread_id: "thread-1",
        title: "Agent live page",
      }),
      project_id: "proj-1",
    });
    emit({
      type: "browser_lease_changed",
      session_id: "session-agent-live",
      lease: {
        session_id: "session-agent-live",
        lease_id: "lease-agent-live",
        owner_kind: "agent",
        owner_id: "agent-1",
        fencing_token: 3,
        status: "active",
        acquired_at: 1,
        expires_at: 100,
        updated_at: 1,
      },
    });
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(panel).toBeInTheDocument();
    const stub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(stub).toHaveAttribute("data-session-id", "session-agent-live"),
    );

    await openThread("Beta");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    const parkedStub = screen.getByTestId("browser-panel-stub");
    expect(parkedStub).toBe(stub);
    expect(parkedStub.closest('[aria-hidden="true"]')).not.toBeNull();

    await openThread("Alpha");
    expect(
      screen.getByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("browser-panel-stub")).toBe(stub);

    // Switching the active workbench tab to Files and leaving the
    // conversation again still preserves the same hidden browser surface.
    await user.click(
      within(panel).getByRole("button", { name: "New workbench tab" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Files" }));
    await waitFor(() =>
      expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );
    await openThread("Beta");
    expect(screen.getByTestId("browser-panel-stub")).toBe(stub);
    await openThread("Alpha");
    expect(screen.getByTestId("browser-panel-stub")).toBe(stub);
  });

  it("orders approval before handoff inline notices and clears each independently", async () => {
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        title: "Checkout login",
        status: "waiting_human",
        handoff: browserHandoff({ session_id: "session-wait" }),
      }),
    });
    await screen.findByTestId("browser-inline-notice");

    emit({
      type: "browser_approval_requested",
      approval: browserApproval({
        session_id: "session-approval",
        thread_id: "thread-1",
      }),
    });
    const notices = await screen.findAllByTestId("browser-inline-notice");
    expect(notices).toHaveLength(2);
    expect(notices[0]).toHaveAttribute(
      "data-browser-inline-notice",
      "approval",
    );
    expect(notices[0]).toHaveAttribute("data-session-id", "session-approval");
    expect(notices[1]).toHaveAttribute("data-browser-inline-notice", "handoff");
    expect(notices[1]).toHaveAttribute("data-session-id", "session-wait");
    expectNoLegacyAttentionText();

    emit({
      type: "browser_approval_resolved",
      approval: browserApproval({
        session_id: "session-approval",
        thread_id: "thread-1",
        status: "denied",
      }),
    });
    await waitFor(() =>
      expect(screen.getAllByTestId("browser-inline-notice")).toHaveLength(1),
    );
    expect(screen.getByTestId("browser-inline-notice")).toHaveAttribute(
      "data-session-id",
      "session-wait",
    );

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        status: "active",
        handoff: browserHandoff({
          session_id: "session-wait",
          status: "completed",
        }),
      }),
    });
    await waitFor(() =>
      expect(
        screen.queryByTestId("browser-inline-notice"),
      ).not.toBeInTheDocument(),
    );
  });

  it("never leaks another thread's agent browser activity into the current thread or a new draft", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-beta-agent",
        thread_id: "thread-2",
        title: "Beta page",
      }),
      project_id: "proj-1",
    });
    // The open stays queued for Beta and never becomes a notice in Alpha.
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([{ sessionId: "session-beta-agent", projectId: "proj-1" }]),
    );
    expect(
      await screen.findByRole("heading", { name: "Alpha" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    // The owning thread picks up its queued open when the user enters it.
    await openThread("Beta");
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    expect(
      within(panel).getByRole("tab", { name: /Beta page/ }),
    ).toHaveAttribute("aria-selected", "true");
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-beta-agent",
      ),
    );
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    await openThread("Alpha");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expectNoLegacyAttentionText();

    // A session from another project is also ignored while queued for its draft.
    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-project-agent",
        thread_id: null,
        space_id: "space-unregistered",
        title: "Project page",
      }),
      project_id: "proj-other",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([
        { sessionId: "session-project-agent", projectId: "proj-other" },
      ]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    // Creating/opening a fresh new thread never carries these notices either.
    await user.click(screen.getByRole("button", { name: "New Thread" }));
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expect(screen.queryByTestId("browser-panel-stub")).not.toBeInTheDocument();
    expectNoLegacyAttentionText();
  });

  it("auto-opens and focuses the Browser tab for an agent-opened session in the current thread", async () => {
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        title: "Agent page",
      }),
      project_id: "proj-1",
    });

    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    expect(
      within(panel).queryByTestId("browser-tab-agent"),
    ).not.toBeInTheDocument();
    expect(
      within(panel).getByTestId("browser-tab-favicon-fallback"),
    ).toBeInTheDocument();
    expect(
      within(panel).getByRole("tab", { name: /Agent page/ }),
    ).toHaveAttribute("aria-selected", "true");
    // Agent activity alone is not an approval/waiting attention state.
    expect(
      within(panel).queryByTestId("browser-tab-attention"),
    ).not.toBeInTheDocument();
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute("data-session-id", "session-agent"),
    );
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expectNoLegacyAttentionText();
  });

  it("keeps another project's thread selectable after an agent browser session names an unknown thread", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const alphaProject = project();
    const betaProject = {
      ...project(),
      project_id: "proj-2",
      name: "Beta Project",
    };
    const alpha = thread({
      thread_id: "thread-1",
      title: "Alpha",
      project_id: alphaProject.project_id,
    });
    const beta = thread({
      thread_id: "thread-2",
      title: "Beta",
      project_id: betaProject.project_id,
    });
    client.http.listProjects.mockResolvedValue([alphaProject, betaProject]);
    client.http.listThreads.mockImplementation(async (projectId: string) =>
      projectId === alphaProject.project_id ? [alpha] : [beta],
    );
    seedThread(client, alpha, { turns: [persistedTurn()] });
    seedThread(client, beta, { turns: [persistedTurn()] });
    const emit = eventEmitter(client);

    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-synthetic-thread",
        thread_id: "braid-lightweight-6",
        title: "HTML preview",
      }),
      project_id: alphaProject.project_id,
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toHaveLength(1),
    );
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(
      await screen.findByRole("heading", { name: "Beta" }),
    ).toBeInTheDocument();
    expect(
      document.querySelector('[data-thread-card][data-thread-id="thread-2"]'),
    ).toHaveAttribute("aria-current", "true");
  });

  it("does not steal focus again when the same agent session navigates repeatedly", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        title: "Agent page",
      }),
      project_id: "proj-1",
    });
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-agent",
      ),
    );

    await user.click(
      within(panel).getByRole("button", { name: "New workbench tab" }),
    );
    await user.click(screen.getByRole("menuitem", { name: "Files" }));
    await waitFor(() =>
      expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
        "aria-selected",
        "true",
      ),
    );

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        url: "https://shop.example.org/cart",
        title: "Agent page 2",
      }),
      project_id: "proj-1",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    expect(
      within(panel).queryByTestId("browser-tab-attention"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    emit({
      type: "browser_lease_changed",
      session_id: "session-agent",
      lease: null,
    });
  });

  it("does not auto-focus over an editable field and adds no notice", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    const composer = screen.getByRole("textbox", { name: "Message" });
    await user.click(composer);
    await user.type(composer, "drafting a message");
    expect(document.activeElement).toBe(composer);

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        title: "Agent page",
      }),
      project_id: "proj-1",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();
  });

  it("keeps a visible host tool page and adds no browser notice after returning", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    await user.keyboard("{Control>}k{/Control}");
    const palette = await screen.findByRole("dialog", {
      name: "Command palette",
    });
    await user.type(
      within(palette).getByRole("combobox", { name: "Search commands" }),
      "Usage",
    );
    await user.click(within(palette).getByRole("option", { name: "Usage" }));

    const usage = await screen.findByRole("region", { name: "Usage" });
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent-tool",
        thread_id: "thread-1",
        title: "Agent page",
      }),
      project_id: "proj-1",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expect(screen.getByRole("region", { name: "Usage" })).toBeInTheDocument();
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expectNoLegacyAttentionText();

    await user.click(within(usage).getByRole("button", { name: "Back" }));
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Usage" })).toBeNull(),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();
  });

  it("binds project-scoped agent sessions to their matching project draft when not editing", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const p = project();
    client.http.listProjects.mockResolvedValue([p]);
    client.http.listThreads.mockResolvedValue([]);
    renderApp(client);
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);
    const emit = eventEmitter(client);

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-other-project",
        thread_id: null,
        space_id: "space-other",
      }),
      project_id: "proj-other",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([
        { sessionId: "session-other-project", projectId: "proj-other" },
      ]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expectNoLegacyAttentionText();

    // The draft composer is focused by default; leave it before the navigation.
    act(() => {
      (document.activeElement as HTMLElement | null)?.blur();
    });
    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-project",
        thread_id: null,
        space_id: "space-unregistered",
      }),
      project_id: "proj-1",
    });
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-project",
      ),
    );

    // Without an event project_id, the session's space project decides.
    emit({
      type: "browser_space_updated",
      space: browserSpace({ space_id: "space-1", project_id: "proj-1" }),
    });
    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-space-project",
        thread_id: null,
        space_id: "space-1",
      }),
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([
        { sessionId: "session-other-project", projectId: "proj-other" },
      ]),
    );
    // A new session arriving while another tab is active does not steal focus.
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    expect(
      panel
        .querySelector(
          '[data-browser-tab-active="true"] [data-testid="browser-panel-stub"]',
        )
        ?.getAttribute("data-session-id"),
    ).toBe("session-project");
  });

  it("does not auto-focus a current-thread agent session when Follow Agent is off", async () => {
    window.localStorage.setItem("braid.browser.followAgent", "false");
    try {
      const { client, emit } = setupTwoThreads();
      renderApp(client);
      await openThread("Alpha");

      emit({
        type: "browser_session_opened_by_agent",
        session: browserSession({
          session_id: "session-agent-follow-off",
          thread_id: "thread-1",
          title: "Follow off page",
        }),
        project_id: "proj-1",
      });
      await waitFor(() =>
        expect(
          client.store.getState().hosts[client.hostId]?.browser
            .pendingAgentOpens,
        ).toEqual([]),
      );
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull();
      expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
      expect(
        screen.queryByTestId("browser-inline-notice"),
      ).not.toBeInTheDocument();
      expectNoLegacyAttentionText();

      // Turning follow back on through the shared window event restores the
      // current-thread auto-focus behavior for later agent opens.
      window.localStorage.setItem("braid.browser.followAgent", "true");
      act(() => {
        window.dispatchEvent(new Event("braid:browser-follow-agent-changed"));
      });
      emit({
        type: "browser_session_opened_by_agent",
        session: browserSession({
          session_id: "session-agent-follow-on",
          thread_id: "thread-1",
          title: "Follow on page",
        }),
        project_id: "proj-1",
      });
      const panel = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      expect(
        panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
      ).toHaveLength(1);
      await waitFor(() =>
        expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
          "data-session-id",
          "session-agent-follow-on",
        ),
      );
    } finally {
      window.localStorage.removeItem("braid.browser.followAgent");
    }
  });

  it("does not switch conversations or show a notice for a desktop remount request in another thread", async () => {
    const bridge = installDesktopBrowserBridge();
    try {
      const { client, emit } = setupTwoThreads();
      renderApp(client);
      await openThread("Alpha");
      emit({
        type: "browser_session_updated",
        session: browserSession({
          session_id: "session-beta-remount",
          thread_id: "thread-2",
          title: "Beta remount page",
        }),
      });
      await waitFor(() =>
        expect(
          client.store
            .getState()
            .hosts[client.hostId]?.browser.sessions.some(
              (session) => session.session_id === "session-beta-remount",
            ),
        ).toBe(true),
      );
      expectNoLegacyAttentionText();

      act(() => {
        bridge.emit({
          type: "session_remount_requested",
          session_id: "session-beta-remount",
        });
      });
      expect(
        screen.getByRole("heading", { name: "Alpha" }),
      ).toBeInTheDocument();
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull();
      expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
      expect(
        screen.queryByTestId("browser-inline-notice"),
      ).not.toBeInTheDocument();
      expectNoLegacyAttentionText();
    } finally {
      bridge.restore();
    }
  });

  it("does not reopen a detached agent session on a desktop remount request", async () => {
    const user = userEvent.setup();
    const bridge = installDesktopBrowserBridge();
    try {
      const { client, emit } = setupTwoThreads();
      enableBrowserClient(client);
      renderApp(client);
      await openThread("Alpha");
      emit({
        type: "browser_session_opened_by_agent",
        session: browserSession({
          session_id: "session-agent-remount",
          thread_id: "thread-1",
          title: "Agent remount page",
        }),
        project_id: "proj-1",
      });
      const panel = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      await waitFor(() =>
        expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
          "data-session-id",
          "session-agent-remount",
        ),
      );
      await user.click(
        within(panel).getByRole("button", {
          name: "Close Agent remount page",
        }),
      );
      await waitFor(() =>
        expect(
          screen.queryByRole("region", { name: "Workbench panel" }),
        ).toBeNull(),
      );
      expect(
        screen.queryByTestId("browser-inline-notice"),
      ).not.toBeInTheDocument();
      expectNoLegacyAttentionText();

      act(() => {
        bridge.emit({
          type: "session_remount_requested",
          session_id: "session-agent-remount",
        });
      });
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull();
      expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
      expect(
        screen.getByRole("heading", { name: "Alpha" }),
      ).toBeInTheDocument();
      expectNoLegacyAttentionText();
    } finally {
      bridge.restore();
    }
  });

  it("opens the bound Browser tab for a desktop remount request in the current thread", async () => {
    const bridge = installDesktopBrowserBridge();
    try {
      const { client, emit } = setupTwoThreads();
      renderApp(client);
      await openThread("Alpha");
      emit({
        type: "browser_session_updated",
        session: browserSession({
          session_id: "session-remount-current",
          thread_id: "thread-1",
          title: "Remount current page",
        }),
      });
      await waitFor(() =>
        expect(
          client.store
            .getState()
            .hosts[client.hostId]?.browser.sessions.some(
              (session) => session.session_id === "session-remount-current",
            ),
        ).toBe(true),
      );

      act(() => {
        bridge.emit({
          type: "session_remount_requested",
          session_id: "session-remount-current",
        });
      });
      const panel = await screen.findByRole("region", {
        name: "Workbench panel",
      });
      expect(
        within(panel).getByRole("tab", { name: /Remount current page/ }),
      ).toHaveAttribute("aria-selected", "true");
      await waitFor(() =>
        expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
          "data-session-id",
          "session-remount-current",
        ),
      );
    } finally {
      bridge.restore();
    }
  });

  it("never auto-opens the Browser tab for a plain human session update", async () => {
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-human",
        thread_id: "thread-1",
        title: "Manual tab",
      }),
    });
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.browser.sessions.map(
            (item) => item.session_id,
          ),
      ).toEqual(["session-human"]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
  });

  it("closing an active agent tab detaches the view without creating an attention notice", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    const closeSpy = enableBrowserClient(client);
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        title: "Agent page",
      }),
      project_id: "proj-1",
    });
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-agent",
      ),
    );

    await user.click(
      within(panel).getByRole("button", { name: "Close Agent page" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    expect(closeSpy).not.toHaveBeenCalled();
    expect(
      client.store
        .getState()
        .hosts[client.hostId]?.browser.sessions.some(
          (item) => item.session_id === "session-agent",
        ),
    ).toBe(true);
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    // Later session updates do not reopen the tab or add a notice.
    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        url: "https://shop.example.org/cart",
        title: "Cart",
      }),
    });
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.browser.sessions.find(
            (item) => item.session_id === "session-agent",
          )?.title,
      ).toBe("Cart"),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expect(
      screen.queryByTestId("browser-inline-notice"),
    ).not.toBeInTheDocument();
    expectNoLegacyAttentionText();

    // A later agent navigation does not reopen the user-closed tab either.
    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
        url: "https://shop.example.org/cart",
        title: "Cart",
      }),
      project_id: "proj-1",
    });
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();
    expectNoLegacyAttentionText();
    expect(closeSpy).not.toHaveBeenCalled();
  });

  it("still closes the host session when closing an ordinary human browser tab", async () => {
    const user = userEvent.setup();
    const { client } = setupTwoThreads();
    const closeSpy = enableBrowserClient(client);
    renderApp(client);
    await openThread("Alpha");

    await user.click(screen.getByTestId("session-context-shortcut-browser"));
    const pendingStub = await screen.findByTestId("browser-panel-stub");
    await user.click(
      within(pendingStub).getByRole("button", {
        name: "resolve pending session",
      }),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-from-first-thread",
      ),
    );
    client.store.upsertBrowserSession(
      client.hostId,
      browserSession({
        session_id: "session-from-first-thread",
        thread_id: "thread-1",
        title: "Resolved Page",
      }),
    );

    await user.click(
      within(panel).getByRole("button", { name: "Close Resolved Page" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    expect(closeSpy).toHaveBeenCalledWith("session-from-first-thread");
    expect(
      client.store
        .getState()
        .hosts[client.hostId]?.browser.sessions.some(
          (item) => item.session_id === "session-from-first-thread",
        ),
    ).toBe(false);
  });
});
