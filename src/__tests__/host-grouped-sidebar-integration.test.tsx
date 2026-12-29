import { createBraidStore, workspaceKeys } from "@braid/client-runtime";
import type { Project, Thread, Workspace } from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useEffect, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";
import type { HostSwitcherHost } from "../features/hosts";
import { makeHostDescriptor } from "./host-fixtures";
import {
  asRecord,
  clickActionEntry,
  clickProjectNewThread,
  createFakeClient,
  dispatched,
  type FakeClient,
  platformHarness,
} from "./support/app-flow-harness";

type AppProps = Parameters<typeof App>[0];
type AppManager = NonNullable<AppProps["manager"]>;
type AppBraidClient = AppProps["client"];

type HostFixture = {
  hostId: string;
  displayName: string;
  kind: HostSwitcherHost["kind"];
  status: HostSwitcherHost["status"];
  projects?: Project[];
  threads?: Record<string, Thread[]>;
  archivedThreads?: Thread[];
  workspaces?: Record<string, Workspace[]>;
  /** False for an unpooled/credential-failed manager row without a client. */
  withClient?: boolean;
  enabled?: boolean;
  credentialError?: string | null;
  /** Rejects every projection request so only pre-seeded cached rows remain. */
  offlineHttp?: boolean;
  /** Seeds the shared store before App mounts, for cached offline rows. */
  seedCache?: boolean;
};

function project(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(
  threadId: string,
  projectId: string,
  title: string,
  overrides: Partial<Thread> = {},
): Thread {
  return {
    thread_id: threadId,
    project_id: projectId,
    workspace_id: `ws-${threadId}`,
    title,
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 1,
    updated_at: 100,
    archived_at: null,
    pinned_at: null,
    ...overrides,
  };
}

function workspace(workspaceId: string, projectId: string): Workspace {
  return {
    workspace_id: workspaceId,
    project_id: projectId,
    kind: "worktree",
    status: "active",
    branch_name: `braid/${workspaceId}`,
    worktree_path: `/worktrees/${workspaceId}`,
    created_at: 1,
    updated_at: 1,
  };
}

function createHarness(fixtures: HostFixture[]) {
  const store = createBraidStore();
  store.setPreferences({ agentSetup: { completedAt: 1 } });
  const listeners = new Set<() => void>();
  let activeHostId = fixtures[0]?.hostId ?? "host-a";
  const clients: Record<string, AppBraidClient> = {};

  for (const fixture of fixtures) {
    const attachments = fixture.archivedThreads ?? [];
    if (fixture.seedCache) {
      store.setProjects(fixture.hostId, fixture.projects ?? []);
      for (const rows of Object.values(fixture.threads ?? {})) {
        for (const row of rows) {
          // Seed directly; the offline host's HTTP projections never answer.
          store.applyEvent(fixture.hostId, {
            seq: row.last_event_seq,
            stream_id: `thread:${row.thread_id}`,
            event: { type: "thread_updated", thread: row },
          });
        }
      }
      for (const row of attachments) {
        store.applyEvent(fixture.hostId, {
          seq: row.last_event_seq,
          stream_id: `thread:${row.thread_id}`,
          event: { type: "thread_updated", thread: row },
        });
      }
      for (const rows of Object.values(fixture.workspaces ?? {})) {
        for (const row of rows) {
          store.applyEvent(fixture.hostId, {
            seq: 1,
            stream_id: `workspace:${row.workspace_id}`,
            event: { type: "workspace_updated", workspace: row },
          });
        }
      }
    }
    store.setHostDescriptor(
      fixture.hostId,
      makeHostDescriptor({
        host_id: fixture.hostId,
        display_name: fixture.displayName,
        kind: fixture.kind,
      }),
    );
    if (fixture.withClient === false) {
      continue;
    }
    const client = createFakeClient();
    client.hostId = fixture.hostId;
    client.store = store;
    const projects = fixture.projects ?? [];
    const threads = fixture.threads ?? {};
    const workspaces = fixture.workspaces ?? {};
    if (fixture.offlineHttp) {
      client.http.listProjects.mockRejectedValue(new Error("host offline"));
      client.http.listThreads.mockRejectedValue(new Error("host offline"));
      client.http.listWorkspaces.mockRejectedValue(new Error("host offline"));
    } else {
      client.http.listProjects.mockImplementation(async () => projects);
      client.http.listThreads.mockImplementation(
        async (projectId: string) => threads[projectId] ?? [],
      );
      client.http.listWorkspaces.mockImplementation(
        async (projectId: string) => workspaces[projectId] ?? [],
      );
    }
    client.http.getNoProject.mockImplementation(async () => null);
    Object.assign(client.http, {
      listArchivedThreads: vi.fn(async () => attachments),
    });
    clients[fixture.hostId] = client as unknown as AppBraidClient;
  }

  const rows: HostSwitcherHost[] = fixtures.map((fixture) => ({
    hostId: fixture.hostId,
    displayName: fixture.displayName,
    kind: fixture.kind,
    status: fixture.status,
    pendingApprovals: 0,
    enabled: fixture.enabled ?? true,
    credentialError: fixture.credentialError ?? null,
  }));
  const selectHost = (hostId: string) => {
    if (!clients[hostId]) {
      return;
    }
    activeHostId = hostId;
    for (const listener of listeners) {
      listener();
    }
  };
  const manager = {
    hosts: () => rows,
    totalPendingApprovals: () => 0,
    pendingApprovals: () => [],
    onUpdate: (listener: () => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    activeHostId: () => activeHostId,
    selectHost,
    clientForHost: (hostId: string) => clients[hostId],
  } as AppManager;
  const select = (hostId: string) => {
    act(() => selectHost(hostId));
  };
  return { manager, clients, select };
}

function HostAwareApp({ manager, clients }: ReturnType<typeof createHarness>) {
  const fallbackHostId = Object.keys(clients)[0] ?? "host-a";
  const [hostId, setHostId] = useState(
    () => manager.activeHostId?.() ?? fallbackHostId,
  );
  useEffect(
    () =>
      manager.onUpdate(() => {
        setHostId(manager.activeHostId?.() ?? fallbackHostId);
      }),
    [manager, fallbackHostId],
  );
  return (
    <AppProviders>
      <App
        client={clients[hostId] ?? clients[fallbackHostId]}
        manager={manager}
      />
    </AppProviders>
  );
}

function renderHarness(fixtures: HostFixture[]) {
  const harness = createHarness(fixtures);
  render(<HostAwareApp {...harness} />);
  return harness;
}

function hostSection(hostId: string): HTMLElement | null {
  const section = document.querySelector(
    `[data-host-group][data-host-id="${hostId}"]`,
  );
  return section instanceof HTMLElement ? section : null;
}

function hostHeader(hostId: string): HTMLElement {
  const header = hostSection(hostId)?.querySelector("[data-host-header]");
  if (!(header instanceof HTMLElement)) {
    throw new Error(`Missing host header for ${hostId}`);
  }
  return header;
}

function threadCard(threadId: string): HTMLElement | null {
  const card = document.querySelector(
    `[data-thread-card][data-thread-id="${threadId}"]`,
  );
  return card instanceof HTMLElement ? card : null;
}

async function waitForCard(threadId: string): Promise<HTMLElement> {
  let card: HTMLElement | null = null;
  await waitFor(() => {
    card = threadCard(threadId);
    expect(card, `thread card ${threadId}`).not.toBeNull();
  });
  if (!card) {
    throw new Error(`Missing thread card ${threadId}`);
  }
  return card;
}

async function waitForHostSection(hostId: string): Promise<HTMLElement> {
  let found: HTMLElement | null = null;
  await waitFor(() => {
    found = hostSection(hostId);
    expect(found, `host section ${hostId}`).not.toBeNull();
  });
  if (!found) {
    throw new Error(`Missing host section ${hostId}`);
  }
  return found as HTMLElement;
}

function hostA(): HostFixture {
  return {
    hostId: "host-a",
    displayName: "Alpha Mac",
    kind: "local_embedded",
    status: "connected",
    projects: [
      project("proj-a", "Alpha Project"),
      project("proj-a2", "Alpha Second"),
    ],
    threads: {
      "proj-a": [thread("thread-a", "proj-a", "Alpha thread")],
      "proj-a2": [thread("thread-a2", "proj-a2", "Alpha second thread")],
    },
  };
}

function hostB(): HostFixture {
  return {
    hostId: "host-b",
    displayName: "Beta Remote",
    kind: "remote_headless",
    status: "connected",
    projects: [project("proj-b", "Beta Project")],
    threads: {
      "proj-b": [thread("thread-b", "proj-b", "Beta thread")],
    },
  };
}

beforeEach(() => {
  localStorage.clear();
  platformHarness.mode = "desktop";
});

describe("host-grouped sidebar integration", () => {
  it("renders two host groups with status dots beside host names, no header add buttons, and hydrates the non-active host", async () => {
    renderHarness([hostA(), hostB()]);

    await waitForCard("thread-a");
    await waitForCard("thread-b");

    expect(hostSection("host-a")).not.toBeNull();
    expect(hostSection("host-b")).not.toBeNull();

    const headerA = hostHeader("host-a");
    expect(headerA).toHaveTextContent("Alpha Mac");
    expect(within(headerA).queryByText("Local")).toBeNull();
    expect(within(headerA).queryByText("Connected")).toBeNull();
    expect(headerA.querySelector("[data-host-count]")).toBeNull();
    expect(headerA.querySelector("[data-host-status-dot]")).toHaveAttribute(
      "aria-label",
      "Connected",
    );
    expect(headerA.querySelectorAll("button")).toHaveLength(0);

    const headerB = hostHeader("host-b");
    expect(headerB).toHaveTextContent("Beta Remote");
    expect(within(headerB).queryByText("Remote")).toBeNull();
    expect(within(headerB).queryByText("Connected")).toBeNull();
    expect(headerB.querySelector("[data-host-count]")).toBeNull();
    expect(headerB.querySelector("[data-host-status-dot]")).toHaveAttribute(
      "aria-label",
      "Connected",
    );
    expect(headerB.querySelectorAll("button")).toHaveLength(0);

    expect(screen.queryByRole("heading", { name: /Hosts/ })).toBeNull();
    const toolbar = screen.getByTestId("sidebar-toolbar");
    expect(
      within(toolbar).getByRole("button", { name: "Project filter" }),
    ).toBeInTheDocument();
    expect(
      within(toolbar).getByRole("button", { name: "Add project" }),
    ).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Add project" })).toHaveLength(
      1,
    );
  });

  it("renders the local host group even when only the local host is present", async () => {
    renderHarness([hostA()]);

    await waitForCard("thread-a");

    expect(document.querySelectorAll("[data-host-group]")).toHaveLength(1);
    const header = hostHeader("host-a");
    expect(header).toHaveTextContent("Alpha Mac");
    expect(within(header).queryByText("Local")).toBeNull();
    expect(within(header).queryByText("Connected")).toBeNull();
    expect(header.querySelector("[data-host-count]")).toBeNull();
    expect(header.querySelectorAll("button")).toHaveLength(0);

    expect(screen.queryByRole("heading", { name: "Projects" })).toBeNull();
    const toolbar = screen.getByTestId("sidebar-toolbar");
    expect(
      within(toolbar).getByRole("button", { name: "Project filter" }),
    ).toBeInTheDocument();
    expect(
      within(toolbar).getByRole("button", { name: "Add project" }),
    ).toBeInTheDocument();
  });

  it("switches active host and opens a thread clicked under another host", async () => {
    const harness = renderHarness([hostA(), hostB()]);
    await waitForCard("thread-a");
    const cardB = await waitForCard("thread-b");

    fireEvent.click(cardB);

    await waitFor(() =>
      expect(harness.manager.activeHostId?.()).toBe("host-b"),
    );
    expect(
      await screen.findByRole("heading", { name: "Beta thread" }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(threadCard("thread-b")).toHaveAttribute("aria-current", "true"),
    );
  });

  it("intersects host and project filter chips, keeps them across a host switch, and clears back to all", async () => {
    const harness = renderHarness([hostA(), hostB()]);
    await waitForCard("thread-a");
    await waitForCard("thread-b");

    fireEvent.click(screen.getByRole("button", { name: "Project filter" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    const hostChips = within(dialog).getByRole("group", {
      name: "Filter by host",
    });
    fireEvent.click(
      within(hostChips).getByRole("button", { name: "Alpha Mac" }),
    );
    await waitFor(() => expect(hostSection("host-b")).toBeNull());
    expect(hostSection("host-a")).not.toBeNull();
    // Filtering to one visible host keeps its host header.
    expect(hostHeader("host-a")).toHaveTextContent("Alpha Mac");

    const projectButton = dialog.querySelector(
      '[data-project-key="host-a:proj-a"] button[aria-pressed]',
    );
    expect(projectButton).not.toBeNull();
    fireEvent.click(projectButton as HTMLElement);
    await waitFor(() =>
      expect(projectButton).toHaveAttribute("aria-pressed", "true"),
    );

    // The project selection hides the host's other project as well.
    await waitFor(() => expect(threadCard("thread-a2")).toBeNull());
    expect(threadCard("thread-a")).not.toBeNull();
    expect(threadCard("thread-b")).toBeNull();

    harness.select("host-b");
    await waitFor(() =>
      expect(harness.manager.activeHostId?.()).toBe("host-b"),
    );
    expect(hostSection("host-a")).not.toBeNull();
    expect(hostSection("host-b")).toBeNull();
    expect(
      within(hostChips).getByRole("button", { name: "Alpha Mac" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      dialog.querySelector(
        '[data-project-key="host-a:proj-a"] button[aria-pressed]',
      ),
    ).toHaveAttribute("aria-pressed", "true");

    // Clearing host chips keeps the project selection, so the other host stays hidden.
    fireEvent.click(
      within(hostChips).getByRole("button", { name: "All hosts" }),
    );
    await waitFor(() =>
      expect(
        within(hostChips).getByRole("button", { name: "Alpha Mac" }),
      ).toHaveAttribute("aria-pressed", "false"),
    );
    expect(hostSection("host-a")).not.toBeNull();
    expect(hostSection("host-b")).toBeNull();

    fireEvent.click(
      within(dialog).getByRole("button", { name: "All projects" }),
    );
    await waitFor(() => expect(hostSection("host-b")).not.toBeNull());
    await waitForCard("thread-b");
  });

  it("renders a grouped empty state for an empty host/project intersection and clears both filters", async () => {
    renderHarness([hostA(), hostB()]);
    await waitForCard("thread-a");
    await waitForCard("thread-b");

    fireEvent.click(screen.getByRole("button", { name: "Project filter" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Project filter",
    });
    const hostChips = within(dialog).getByRole("group", {
      name: "Filter by host",
    });
    fireEvent.click(
      within(hostChips).getByRole("button", { name: "Alpha Mac" }),
    );
    await waitFor(() => expect(hostSection("host-b")).toBeNull());

    // Choose a project that belongs to the filtered-out host.
    const otherHostProject = dialog.querySelector(
      '[data-project-key="host-b:proj-b"] button[aria-pressed]',
    );
    expect(otherHostProject).not.toBeNull();
    fireEvent.click(otherHostProject as HTMLElement);

    await waitFor(() =>
      expect(
        screen.getByText("No conversations match the current filter."),
      ).toBeInTheDocument(),
    );
    expect(hostSection("host-a")).toBeNull();
    expect(hostSection("host-b")).toBeNull();

    fireEvent.keyDown(document, { key: "Escape", code: "Escape" });
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Project filter" }),
      ).toBeNull(),
    );
    fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));

    await waitFor(() => expect(hostSection("host-a")).not.toBeNull());
    await waitFor(() => expect(hostSection("host-b")).not.toBeNull());
    await waitForCard("thread-a");
    await waitForCard("thread-b");
    expect(
      screen.queryByText("No conversations match the current filter."),
    ).toBeNull();
  });

  it("searches across connected hosts with host labels and opens a remote result", async () => {
    const harness = createHarness([hostA(), hostB()]);
    const searchA = vi.fn(async () => ({
      results: [
        {
          thread_id: "thread-a",
          project_id: "proj-a",
          title: "Alpha quasar hit",
          match_kind: "title",
          archived_at: null,
          updated_at: 100,
        },
      ],
    }));
    const searchB = vi.fn(async () => ({
      results: [
        {
          thread_id: "thread-b",
          project_id: "proj-b",
          title: "Beta quasar hit",
          match_kind: "title",
          archived_at: null,
          updated_at: 100,
        },
      ],
    }));
    Object.assign(harness.clients["host-a"].http, {
      searchThreads: searchA,
    });
    Object.assign(harness.clients["host-b"].http, {
      searchThreads: searchB,
    });
    render(<HostAwareApp {...harness} />);
    await waitForCard("thread-a");
    await waitForCard("thread-b");

    fireEvent.click(screen.getByRole("button", { name: "Search threads" }));
    const dialog = await screen.findByRole("dialog", {
      name: "Search threads",
    });
    const input = within(dialog).getByRole("searchbox", {
      name: "Search threads",
    });
    fireEvent.change(input, { target: { value: "quasar" } });

    await waitFor(() => {
      expect(dialog.querySelectorAll('[role="option"]')).toHaveLength(2);
    });
    const rowA = dialog.querySelector(
      '[role="option"][data-thread-id="thread-a"]',
    );
    const rowB = dialog.querySelector(
      '[role="option"][data-thread-id="thread-b"]',
    );
    expect(rowA).not.toBeNull();
    expect(rowB).not.toBeNull();
    expect(rowA).toHaveAttribute("data-host-id", "host-a");
    expect(rowB).toHaveAttribute("data-host-id", "host-b");
    expect(rowA).toHaveTextContent("Alpha Mac");
    expect(rowB).toHaveTextContent("Beta Remote");
    expect(searchA).toHaveBeenCalledWith("quasar", undefined, 50);
    expect(searchB).toHaveBeenCalledWith("quasar", undefined, 50);

    fireEvent.click(rowB as HTMLElement);

    await waitFor(() =>
      expect(harness.manager.activeHostId?.()).toBe("host-b"),
    );
    expect(
      await screen.findByRole("heading", { name: "Beta thread" }),
    ).toBeInTheDocument();
  });

  it("keeps the top New Thread picker listing the active host's projects", async () => {
    renderHarness([hostA(), hostB()]);
    await waitForCard("thread-a");
    await waitForCard("thread-b");
    // The grouped sidebar has no per-host add buttons; only the toolbar keeps one.
    expect(screen.getAllByRole("button", { name: "Add project" })).toHaveLength(
      1,
    );

    fireEvent.click(screen.getByRole("button", { name: "New Thread" }));
    const picker = await screen.findByRole("dialog", {
      name: "Choose project",
    });

    expect(
      within(picker).getByRole("option", { name: /Alpha Project/i }),
    ).toBeInTheDocument();
    expect(
      within(picker).queryByRole("option", { name: /Beta Project/i }),
    ).toBeNull();
    expect(
      within(picker).getByRole("option", { name: /No Project/i }),
    ).toBeInTheDocument();
    expect(
      within(picker).getByRole("option", { name: /New project/i }),
    ).toBeInTheDocument();
  });

  it("updates a sidebar branch label from a renamed workspace event", async () => {
    const fixture = hostA();
    fixture.workspaces = {
      "proj-a": [workspace("ws-thread-a", "proj-a")],
    };
    const harness = renderHarness([fixture]);
    const card = await waitForCard("thread-a");
    await waitFor(() => expect(card).toHaveTextContent("braid/ws-thread-a"));

    act(() => {
      harness.clients["host-a"].store.applyEvent("host-a", {
        seq: 2,
        stream_id: "host:host-a",
        event: {
          type: "workspace_updated",
          workspace: {
            ...workspace("ws-thread-a", "proj-a"),
            branch_name: "fix/sidebar-sync",
            worktree_path: "/worktrees/fix-sidebar-sync",
          },
        },
      });
    });

    await waitFor(() =>
      expect(threadCard("thread-a")).toHaveTextContent("fix/sidebar-sync"),
    );
  });

  it("refetches the sidebar workspace query after creating a worktree thread", async () => {
    const user = userEvent.setup();
    const fixture: HostFixture = {
      hostId: "host-a",
      displayName: "Alpha Mac",
      kind: "local_embedded",
      status: "connected",
      projects: [project("proj-a", "Alpha Project")],
      threads: {},
    };
    const harness = createHarness([fixture]);
    const appClient = harness.clients["host-a"];
    const client = appClient as unknown as FakeClient;
    const mainWorkspace: Workspace = {
      workspace_id: "ws-main",
      project_id: "proj-a",
      kind: "main",
      status: "active",
      branch_name: "main",
      worktree_path: "/work/proj-a",
      created_at: 1,
      updated_at: 1,
    };
    const worktreeWorkspace: Workspace = {
      workspace_id: "ws-worktree",
      project_id: "proj-a",
      kind: "worktree",
      status: "active",
      branch_name: "braid/isolated-new",
      worktree_path: "/worktrees/proj-a/braid-isolated-new",
      created_at: 1,
      updated_at: 1,
    };
    let worktreeCreated = false;
    let releaseWorkspaceRead: () => void = () => {};
    const workspaceReadGate = new Promise<void>((resolve) => {
      releaseWorkspaceRead = resolve;
    });
    client.http.listWorkspaces.mockImplementation(async () => {
      if (worktreeCreated) {
        await workspaceReadGate;
        return [mainWorkspace, worktreeWorkspace];
      }
      return [mainWorkspace];
    });
    const originalSubmit = client.submit.getMockImplementation() as
      | ((command: unknown) => Promise<unknown>)
      | undefined;
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "thread_create") {
        worktreeCreated = true;
        const created = thread("thread-new", "proj-a", "Auth refactor", {
          workspace_id: "ws-worktree",
        });
        return {
          command_id: String(record.command_id ?? "cmd-1"),
          status: "accepted",
          data: created,
          error: null,
        };
      }
      return originalSubmit?.(command);
    });

    const queryClient = new QueryClient({
      defaultOptions: {
        queries: {
          retry: false,
          refetchOnWindowFocus: false,
          staleTime: 5_000,
        },
      },
    });
    render(
      <QueryClientProvider client={queryClient}>
        <App client={appClient} manager={harness.manager} />
      </QueryClientProvider>,
    );

    const sidebarKey = workspaceKeys.sidebar("host-a", "proj-a");
    expect(sidebarKey.slice(0, workspaceKeys.all("host-a").length)).toEqual(
      workspaceKeys.all("host-a"),
    );
    await waitFor(() =>
      expect(
        queryClient
          .getQueryData<Workspace[]>(sidebarKey)
          ?.map((row) => row.workspace_id),
      ).toEqual(["ws-main"]),
    );

    await clickProjectNewThread(user, "Alpha Project");
    const draft = await screen.findByPlaceholderText(
      "Ask anything, @ to mention, / for skills and commands",
    );
    await user.type(draft, "start in a worktree");
    await user.click(await screen.findByLabelText("Branch"));
    await clickActionEntry(user, /start new thread in isolated worktree/i);
    await waitFor(() =>
      expect(dispatched(client, "thread_create").length).toBeGreaterThan(0),
    );

    // The new card renders from the thread row before the workspace read lands,
    // so it starts on the project default branch.
    const card = await waitForCard("thread-new");
    await waitFor(() => expect(card).toHaveTextContent("main"));
    expect(
      queryClient
        .getQueryData<Workspace[]>(sidebarKey)
        ?.map((row) => row.workspace_id),
    ).toEqual(["ws-main"]);

    releaseWorkspaceRead();
    await waitFor(() =>
      expect(
        queryClient
          .getQueryData<Workspace[]>(sidebarKey)
          ?.map((row) => row.workspace_id),
      ).toEqual(["ws-main", "ws-worktree"]),
    );
    await waitFor(() =>
      expect(threadCard("thread-new")).toHaveTextContent("braid/isolated-new"),
    );
  });

  it("opens a cached offline host thread read-only with both composers locked", async () => {
    const harness = renderHarness([
      hostA(),
      {
        hostId: "host-b",
        displayName: "Beta Remote",
        kind: "remote_headless",
        status: "offline",
        projects: [project("proj-b", "Beta Project")],
        threads: {
          "proj-b": [thread("thread-b", "proj-b", "Beta thread")],
        },
        workspaces: {
          "proj-b": [workspace("ws-thread-b", "proj-b")],
        },
        offlineHttp: true,
        seedCache: true,
      },
    ]);
    await waitForCard("thread-a");
    const cardB = await waitForCard("thread-b");

    fireEvent.click(cardB);

    await waitFor(() =>
      expect(harness.manager.activeHostId?.()).toBe("host-b"),
    );
    expect(
      await screen.findByRole("heading", { name: "Beta thread" }),
    ).toBeInTheDocument();
    const notice = await screen.findByTestId("offline-readonly-notice");
    expect(notice).toHaveTextContent(
      "Host is offline. This conversation is read-only; reconnect to continue.",
    );
    expect(screen.getByTestId("offline-readonly-banner")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
  });

  it("renders a credential-failed managed host as an unavailable group with no clickable rows", async () => {
    renderHarness([
      hostA(),
      {
        hostId: "host-c",
        displayName: "Gamma Failed",
        kind: "remote_headless",
        status: "offline",
        withClient: false,
        credentialError: "Credential exchange failed",
      },
    ]);
    await waitForCard("thread-a");

    const section = await waitForHostSection("host-c");
    expect(
      within(section).getByText("Credential exchange failed"),
    ).toBeInTheDocument();
    expect(section.querySelector("[data-host-unavailable]")).not.toBeNull();
    expect(section.querySelector("[data-thread-card]")).toBeNull();
    const header = hostHeader("host-c");
    expect(header.querySelector("[data-host-count]")).toBeNull();
    expect(header.querySelectorAll("button")).toHaveLength(0);
  });
});
