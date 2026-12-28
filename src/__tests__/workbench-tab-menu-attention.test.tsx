import type {
  BrowserApproval,
  BrowserSession,
  BrowserSpace,
  EventEnvelope,
} from "@braid/protocol-ts";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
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
  return {
    SiteFavicon,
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

describe("thread-scoped browser attention", () => {
  beforeEach(() => {
    localStorage.clear();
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

  it("scopes approvals to the matching thread after a late session thread_id arrives", async () => {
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
    expect(screen.queryByText("Browser approval needed")).toBeNull();

    // The later session update attaches the pending approval to Beta only.
    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-browser-2",
        thread_id: "thread-2",
        title: "Files tab",
      }),
    });
    expect(screen.queryByText("Browser approval needed")).toBeNull();

    await openThread("Beta");
    expect(screen.getByText("Browser approval needed")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Browser wants to run download_file on https://files.example.org.",
      ),
    ).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Open browser" }));
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute(
        "data-session-id",
        "session-browser-2",
      ),
    );

    emit({
      type: "browser_approval_resolved",
      approval: browserApproval({
        session_id: "session-browser-2",
        thread_id: "thread-2",
        status: "approved",
      }),
    });
    expect(screen.queryByText("Browser approval needed")).toBeNull();
  });

  it("shows waiting notices with the session title, focuses the session, and clears on close", async () => {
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
      }),
    });
    expect(screen.getByText("Browser needs you")).toBeInTheDocument();
    expect(
      screen.getByText("Browser is waiting for you to sign in or take over."),
    ).toBeInTheDocument();
    expect(screen.getByText("Checkout login")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Open browser" }));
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
    expect(screen.queryByText("Browser needs you")).toBeNull();
    await waitFor(() =>
      expect(screen.queryByTestId("browser-tab-attention")).toBeNull(),
    );
  });

  it("clears a waiting notice when the session leaves waiting_human", async () => {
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
    expect(screen.getByText("Browser needs you")).toBeInTheDocument();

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
    expect(screen.queryByText("Browser needs you")).toBeNull();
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

  it("prefers an approval card over a waiting notice on the same thread", async () => {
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
    expect(screen.getByText("Browser needs you")).toBeInTheDocument();

    emit({
      type: "browser_approval_requested",
      approval: browserApproval({
        session_id: "session-approval",
        thread_id: "thread-1",
      }),
    });
    expect(screen.getByText("Browser approval needed")).toBeInTheDocument();
    expect(screen.queryByText("Browser needs you")).toBeNull();

    emit({
      type: "browser_approval_resolved",
      approval: browserApproval({
        session_id: "session-approval",
        thread_id: "thread-1",
        status: "denied",
      }),
    });
    expect(screen.queryByText("Browser approval needed")).toBeNull();
    expect(screen.getByText("Browser needs you")).toBeInTheDocument();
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
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute("data-session-id", "session-agent"),
    );
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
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
      ).toEqual([]),
    );

    await user.click(screen.getByRole("button", { name: "Beta" }));
    expect(
      await screen.findByRole("heading", { name: "Beta" }),
    ).toBeInTheDocument();
    expect(
      document.querySelector('[data-thread-card][data-thread-id="thread-2"]'),
    ).toHaveAttribute("aria-current", "true");
  });

  it("switches to the opener thread and binds an agent-opened session there instead of the viewed thread", async () => {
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
    await waitFor(() =>
      expect(
        client.store.getState().hosts[client.hostId]?.browser.pendingAgentOpens,
      ).toEqual([]),
    );
    await screen.findByRole("heading", { name: "Beta" });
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

    await openThread("Alpha");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByTestId("browser-panel-stub")).toBeNull();

    await user.click(screen.getByRole("button", { name: "Beta" }));
    const reopened = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      reopened.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-session-id",
        "session-beta-agent",
      ),
    );

    await openThread("Alpha");
    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-project-agent",
        thread_id: null,
        space_id: "space-unregistered",
        title: "Project page",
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
  });

  it("leaves a visible host tool page and reveals the Browser tab for auto-open", async () => {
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

    expect(
      await screen.findByRole("region", { name: "Usage" }),
    ).toBeInTheDocument();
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
      expect(screen.queryByRole("region", { name: "Usage" })).toBeNull(),
    );
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(1);
    expect(
      within(panel).getByRole("tab", { name: /Agent page/ }),
    ).toHaveAttribute("aria-selected", "true");
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute(
        "data-session-id",
        "session-agent-tool",
      ),
    );
  });

  it("binds project-scoped agent sessions to their matching project draft", async () => {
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
      ).toEqual([]),
    );
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();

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
        panel
          .querySelector(
            '[data-browser-tab-active="true"] [data-testid="browser-panel-stub"]',
          )
          ?.getAttribute("data-session-id"),
      ).toBe("session-space-project"),
    );
    expect(
      panel.querySelectorAll('[data-workbench-tab-kind="browser"]'),
    ).toHaveLength(2);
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

  it("does not reopen the Browser tab after it is closed and the session updates", async () => {
    const user = userEvent.setup();
    const { client, emit } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    emit({
      type: "browser_session_opened_by_agent",
      session: browserSession({
        session_id: "session-agent",
        thread_id: "thread-1",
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
      within(panel).getByRole("button", { name: "Close New Tab" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
    await waitFor(() =>
      expect(
        client.store
          .getState()
          .hosts[client.hostId]?.browser.sessions.some(
            (item) => item.session_id === "session-agent",
          ),
      ).toBe(false),
    );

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
  });
});
