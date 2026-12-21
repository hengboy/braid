import type {
  BrowserApproval,
  BrowserSession,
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
  return {
    BrowserPanel: ({
      focusSessionId,
      onActiveSessionChange,
    }: {
      focusSessionId?: string | null;
      onActiveSessionChange?: (sessionId: string | null) => void;
    }) =>
      createElement(
        "div",
        {
          "data-testid": "browser-panel-stub",
          "data-focus-session-id": focusSessionId ?? "",
        },
        createElement(
          "button",
          {
            type: "button",
            onClick: () => onActiveSessionChange?.("session-from-first-thread"),
          },
          "simulate active session",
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

  it("closed thread header opens Browser/Files/Review and hides its trigger when the panel opens", async () => {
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
    const triggers = screen.getAllByRole("button", {
      name: "New workbench tab",
    });
    expect(triggers).toHaveLength(1);
    const trigger = triggers[0];
    if (!trigger) {
      throw new Error("missing workbench tab trigger");
    }
    expect(workspace).toContainElement(trigger);

    await user.click(trigger);
    expect(
      screen.getByRole("menuitem", { name: "Browser" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Files" })).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: "Review" }),
    ).toBeInTheDocument();

    // Choosing Files opens the panel with the Files tab active.
    await user.click(screen.getByRole("menuitem", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(within(panel).getByRole("tab", { name: "Files" })).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // The closed-header trigger yields to the panel's own tab-bar trigger.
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

    // Existing header Review control still focuses the open Review tab.
    await user.click(screen.getByRole("button", { name: "Review" }));
    expect(within(panel).getByRole("tab", { name: "Review" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
  });

  it("draft header shows the labelled + Workbench menu with only available entries", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([]);

    renderApp(client);
    await screen.findByRole("button", { name: /^project$/i });
    await chooseLabelledOption(user, /^project$/i, /braid/i);

    const trigger = await screen.findByRole("button", {
      name: "New workbench tab",
    });
    expect(trigger).toHaveTextContent("Workbench");
    await user.click(trigger);
    expect(
      screen.getByRole("menuitem", { name: "Browser" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Files" })).toBeInTheDocument();
    expect(screen.queryByRole("menuitem", { name: "Review" })).toBeNull();

    await user.click(screen.getByRole("menuitem", { name: "Browser" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      panel.querySelector('[data-workbench-tab-kind="browser"]'),
    ).not.toBeNull();
    expect(
      screen.getAllByRole("button", { name: "New workbench tab" }),
    ).toHaveLength(1);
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
        "data-focus-session-id",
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
    const browserStub = await screen.findByTestId("browser-panel-stub");
    await waitFor(() =>
      expect(browserStub).toHaveAttribute(
        "data-focus-session-id",
        "session-wait",
      ),
    );

    emit({
      type: "browser_session_updated",
      session: browserSession({
        session_id: "session-wait",
        thread_id: "thread-1",
        status: "closed",
      }),
    });
    expect(screen.queryByText("Browser needs you")).toBeNull();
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

  it("resets the active browser session mirror when switching to another thread", async () => {
    const user = userEvent.setup();
    const { client } = setupTwoThreads();
    renderApp(client);
    await openThread("Alpha");

    await user.click(screen.getByRole("button", { name: "New workbench tab" }));
    await user.click(screen.getByRole("menuitem", { name: "Browser" }));
    const alphaStub = await screen.findByTestId("browser-panel-stub");
    await user.click(
      within(alphaStub).getByRole("button", {
        name: "simulate active session",
      }),
    );
    await waitFor(() =>
      expect(alphaStub).toHaveAttribute(
        "data-focus-session-id",
        "session-from-first-thread",
      ),
    );

    await openThread("Beta");
    await user.click(screen.getByRole("button", { name: "New workbench tab" }));
    await user.click(screen.getByRole("menuitem", { name: "Browser" }));
    await waitFor(() =>
      expect(screen.getByTestId("browser-panel-stub")).toHaveAttribute(
        "data-focus-session-id",
        "",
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
});
