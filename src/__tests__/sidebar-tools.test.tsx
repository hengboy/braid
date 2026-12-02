import { createBraidStore } from "@braid/client-runtime";
import type {
  EventEnvelope,
  HostDescriptor,
  Project,
  ProjectIssues,
  ProjectPullRequests,
  Thread,
  Turn,
  UsageSummary,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../app/App";
import { AppProviders } from "../app/providers";

const platformHarness = vi.hoisted(() => ({ mode: "web" as "tauri" | "web" }));

vi.mock("../platform", () => ({
  get platformMode() {
    return platformHarness.mode;
  },
  getPlatform: vi.fn(async () => ({
    mode: platformHarness.mode,
    getLocalHostEndpoint: vi.fn(async () => ({
      base_url: "http://127.0.0.1:1",
      ws_url: "ws://127.0.0.1:1/ws/rpc",
    })),
    pickDirectory: vi.fn(async () => null),
    openInExternalEditor: vi.fn(async () => undefined),
    revealInFileManager: vi.fn(async () => undefined),
    windowControl: vi.fn(async () => undefined),
    updateTrayBadge: vi.fn(async () => undefined),
    updateTrayMenu: vi.fn(async () => undefined),
    onTrayAction: vi.fn(async () => () => undefined),
  })),
}));

type AppClient = Parameters<typeof App>[0]["client"];
const HOST_ID = "local-host";

function descriptor(
  capabilities: Partial<HostDescriptor["capabilities"]> = {},
): HostDescriptor {
  return {
    host_id: HOST_ID,
    display_name: "Local Host",
    kind: "local_embedded",
    os: "darwin",
    arch: "arm64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: 1,
    available_providers: [],
    capabilities: {
      supports_pty: true,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: false,
      supports_issue_sync: false,
      ...capabilities,
    },
  };
}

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

function thread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-a",
    project_id: "proj-a",
    workspace_id: "ws-a",
    title: "Auth refactor",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 10,
    pinned_at: null,
    snoozed_until: null,
    archived_at: null,
    ...overrides,
  };
}

function usageFixture(overrides: Partial<UsageSummary> = {}): UsageSummary {
  return {
    days: 30,
    totals: {
      input_tokens: 120,
      output_tokens: 80,
      total_tokens: 200,
      cost_usd: 0.5,
    },
    providers: [
      {
        key: "codex",
        usage: {
          input_tokens: 100,
          output_tokens: 60,
          total_tokens: 160,
          cost_usd: null,
        },
      },
      {
        key: "claude",
        usage: {
          input_tokens: 20,
          output_tokens: 20,
          total_tokens: 40,
          cost_usd: 0.5,
        },
      },
    ],
    models: [
      {
        key: "codex-model",
        usage: {
          input_tokens: 100,
          output_tokens: 60,
          total_tokens: 160,
          cost_usd: null,
        },
      },
    ],
    projects: [
      {
        key: "proj-a",
        usage: {
          input_tokens: 120,
          output_tokens: 80,
          total_tokens: 200,
          cost_usd: 0.5,
        },
      },
      {
        key: "no-project",
        usage: {
          input_tokens: 0,
          output_tokens: 0,
          total_tokens: 0,
          cost_usd: null,
        },
      },
    ],
    ...overrides,
  };
}

function pullRequests(projectId: string, count: number): ProjectPullRequests {
  return {
    project_id: projectId,
    unavailable: false,
    pull_requests: Array.from({ length: count }, (_, index) => ({
      number: 100 + index,
      title: index === 0 ? "Fix the widget" : `Pull request ${index}`,
      state: "open",
      head_branch: index === 0 ? "feature/widget" : `feature/${index}`,
      base_branch: "main",
      url: `https://github.com/acme/${projectId}/pull/${100 + index}`,
    })),
  };
}

function issues(projectId: string, count: number): ProjectIssues {
  return {
    project_id: projectId,
    unavailable: false,
    issues: Array.from({ length: count }, (_, index) => ({
      number: 7 + index,
      title: index === 0 ? "Crash on launch" : `Issue ${index}`,
      labels: index === 0 ? ["bug", "ui"] : [],
      url: `https://github.com/acme/${projectId}/issues/${7 + index}`,
    })),
  };
}

function createFakeClient() {
  const store = createBraidStore();
  const listeners = new Set<(envelope: EventEnvelope) => void>();
  const submit = vi.fn(async (command: unknown) => {
    const record = command as Record<string, unknown>;
    return {
      command_id: String(record.command_id ?? "cmd-1"),
      status: "accepted",
      data: null,
      error: null,
    };
  });

  return {
    hostId: HOST_ID,
    store,
    submit,
    subscribeThread: vi.fn(async () => undefined),
    reconnect: vi.fn(async () => undefined),
    onEvent: (listener: (envelope: EventEnvelope) => void) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    http: {
      health: vi.fn(async () => ({
        status: "ok",
        version: "0.1.0",
        protocol_version: 1,
        host_id: HOST_ID,
      })),
      listProjects: vi.fn(async () => [] as Project[]),
      createProject: vi.fn(async () => project("proj-a", "Alpha")),
      getNoProject: vi.fn(async () => project("no-project", "No Project")),
      ensureNoProject: vi.fn(async () => project("no-project", "No Project")),
      updateProject: vi.fn(
        async (id: string, patch: Record<string, unknown>) => ({
          ...project(id, id),
          ...patch,
        }),
      ),
      listThreads: vi.fn(async () => [] as Thread[]),
      listWorkspaces: vi.fn(async () => [
        {
          workspace_id: "ws-a",
          project_id: "proj-a",
          kind: "worktree" as const,
          status: "active" as const,
          branch_name: "braid/auth",
          worktree_path: "/worktrees/braid/auth",
          base_branch: "main",
          created_at: 1,
          updated_at: 1,
        },
      ]),
      listTurns: vi.fn(async () => [] as Turn[]),
      listCheckpoints: vi.fn(async () => []),
      listArchivedThreads: vi.fn(async () => [] as Thread[]),
      searchThreads: vi.fn(async () => ({ results: [] })),
      listPtySessions: vi.fn(async () => []),
      closePtySession: vi.fn(async () => undefined),
      getDiff: vi.fn(async () => ({
        files: [],
        patches: [],
        next_cursor: null,
        has_more: false,
      })),
      listQuickActions: vi.fn(async () => ({
        workspace_id: "ws-a",
        actions: [],
        warnings: [],
        pending_approvals: [],
      })),
      createPtySession: vi.fn(async () => ({
        session_id: "pty-1",
        status: "running",
      })),
      listAttachments: vi.fn(async () => []),
      uploadAttachment: vi.fn(async () => {
        throw new Error("unused");
      }),
      getAttachment: vi.fn(async () => new Blob(["attachment"])),
      getBlob: vi.fn(async () => new Blob(["blob"])),
      pair: vi.fn(async () => ({
        token: "unused",
        token_id: "tok-1",
        device_name: "browser",
      })),
      getUsage: vi.fn(async (_days?: number) => usageFixture()),
      getProjectPullRequests: vi.fn(async (projectId: string) =>
        pullRequests(projectId, projectId === "proj-a" ? 60 : 0),
      ),
      getProjectIssues: vi.fn(async (projectId: string) =>
        issues(projectId, projectId === "proj-a" ? 60 : 0),
      ),
    },
  };
}

type FakeClient = ReturnType<typeof createFakeClient>;

function seedThread(client: FakeClient): void {
  const row = thread();
  client.store.applySnapshot(client.hostId, row.thread_id, {
    thread: row,
    turns: [],
    queued_turns: [],
    approvals: [],
    action_approvals: [],
    attachments: [],
    committed_seq: 1,
    hot: null,
  });
}

function renderApp(client: FakeClient) {
  return render(
    <AppProviders>
      <App client={client as unknown as AppClient} />
    </AppProviders>,
  );
}

async function sidebar(): Promise<HTMLElement> {
  return screen.findByRole("complementary", { name: /projects/i });
}

function dispatched(
  client: FakeClient,
  method: string,
): Record<string, unknown>[] {
  return client.submit.mock.calls
    .map(([command]) => command as Record<string, unknown>)
    .filter((record) => record.method === method);
}

describe("sidebar tool pages", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("gates Pull requests and Issues on their capability bits", async () => {
    const off = createFakeClient();
    off.store.setHostDescriptor(HOST_ID, descriptor());
    const first = renderApp(off);
    const firstSidebar = await sidebar();
    expect(
      within(firstSidebar).getByRole("button", { name: "Usage" }),
    ).toBeInTheDocument();
    expect(
      within(firstSidebar).queryByRole("button", { name: "Pull requests" }),
    ).toBeNull();
    expect(
      within(firstSidebar).queryByRole("button", { name: "Issues" }),
    ).toBeNull();
    first.unmount();

    const on = createFakeClient();
    on.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true, supports_issue_sync: true }),
    );
    renderApp(on);
    const secondSidebar = await sidebar();
    expect(
      within(secondSidebar).getByRole("button", { name: "Pull requests" }),
    ).toBeInTheDocument();
    expect(
      within(secondSidebar).getByRole("button", { name: "Issues" }),
    ).toBeInTheDocument();
  });

  it("replaces the workspace, hides the drawer and restores it on Back", async () => {
    const user = userEvent.setup();
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ drawer: { open: true, tab: "diff" } }),
    );
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.listThreads.mockResolvedValue([thread()]);
    seedThread(client);

    renderApp(client);
    const rootSidebar = await sidebar();
    expect(
      await screen.findByRole("region", { name: "Review drawer" }),
    ).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Ask anything/)).toBeInTheDocument();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    expect(usage).toBeInTheDocument();
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Review drawer" })).toBeNull();
    expect(screen.queryByPlaceholderText(/Ask anything/)).toBeNull();

    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.queryByRole("region", { name: "Usage" })).toBeNull();
    expect(
      await screen.findByPlaceholderText(/Ask anything/),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: "Review drawer" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Review" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("reports usage totals and groups for the selected period", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    renderApp(client);
    const rootSidebar = await sidebar();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(30));

    expect(
      within(usage).getByRole("button", { name: "Last 30 days" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(within(usage).getByText("200 tokens")).toBeInTheDocument();
    expect(within(usage).getByText("$0.50")).toBeInTheDocument();

    const providers = within(usage).getByRole("list", { name: "Providers" });
    const codexRow = within(providers).getByText("codex").closest("li");
    expect(codexRow).not.toBeNull();
    expect(codexRow).toHaveTextContent("160");
    expect(codexRow).not.toHaveTextContent(/\$|cost/i);
    const claudeRow = within(providers).getByText("claude").closest("li");
    expect(claudeRow).toHaveTextContent("$0.50");

    const projects = within(usage).getByRole("list", { name: "Projects" });
    expect(within(projects).getByText("Alpha")).toBeInTheDocument();
    expect(within(projects).getByText("No Project")).toBeInTheDocument();
    expect(
      within(usage).getByRole("heading", { name: "Models" }),
    ).toBeInTheDocument();

    client.http.getUsage.mockResolvedValue(
      usageFixture({
        days: 7,
        totals: {
          input_tokens: 12,
          output_tokens: 8,
          total_tokens: 20,
          cost_usd: 0.1,
        },
      }),
    );
    await user.click(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(7));
    expect(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(await within(usage).findByText("20 tokens")).toBeInTheDocument();
  });

  it("shows the empty usage state for a period without turns", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        totals: {
          input_tokens: 0,
          output_tokens: 0,
          total_tokens: 0,
          cost_usd: null,
        },
        providers: [],
        models: [],
        projects: [],
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });

    expect(within(usage).getByText(/no usage/i)).toBeInTheDocument();
    expect(within(usage).queryByText(/NaN/)).toBeNull();
  });

  it("lists bounded pull requests per project, refreshes and degrades per project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getProjectPullRequests.mockImplementation(
      async (projectId: string) =>
        projectId === "proj-a"
          ? pullRequests(projectId, 60)
          : {
              project_id: projectId,
              pull_requests: [],
              unavailable: true,
            },
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", {
      name: "Pull requests",
    });
    await waitFor(() =>
      expect(client.http.getProjectPullRequests).toHaveBeenCalledWith("proj-a"),
    );
    expect(client.http.getProjectPullRequests).toHaveBeenCalledWith("proj-b");

    const alpha = await screen.findByRole("region", {
      name: "Alpha pull requests",
    });
    expect(within(alpha).getAllByRole("article")).toHaveLength(50);
    const link = within(alpha).getByRole("link", { name: /Fix the widget/ });
    expect(link).toHaveAttribute(
      "href",
      pullRequests("proj-a", 1).pull_requests[0].url,
    );
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
    expect(alpha).toHaveTextContent("open");
    expect(alpha).toHaveTextContent("feature/widget");
    expect(alpha).toHaveTextContent("main");

    const beta = screen.getByRole("region", { name: "Beta pull requests" });
    expect(beta).toHaveTextContent(/unavailable/i);

    const before = client.http.getProjectPullRequests.mock.calls.length;
    await user.click(within(page).getByRole("button", { name: "Refresh" }));
    await waitFor(() =>
      expect(client.http.getProjectPullRequests.mock.calls.length).toBe(
        before + 2,
      ),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("lists bounded read-only issues per project, refreshes and degrades per project", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_issue_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getProjectIssues.mockImplementation(
      async (projectId: string) =>
        projectId === "proj-a"
          ? issues(projectId, 60)
          : { project_id: projectId, issues: [], unavailable: true },
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const page = await screen.findByRole("region", { name: "Issues" });
    await waitFor(() =>
      expect(client.http.getProjectIssues).toHaveBeenCalledWith("proj-a"),
    );

    const alpha = await screen.findByRole("region", {
      name: "Alpha issues",
    });
    expect(within(alpha).getAllByRole("article")).toHaveLength(50);
    expect(alpha).toHaveTextContent("#7");
    expect(alpha).toHaveTextContent("Crash on launch");
    expect(alpha).toHaveTextContent("bug");
    expect(alpha).toHaveTextContent("ui");
    const link = within(alpha).getByRole("link", { name: /Crash on launch/ });
    expect(link).toHaveAttribute("href", issues("proj-a", 1).issues[0].url);
    expect(link).toHaveAttribute("rel", "noopener noreferrer");

    const beta = screen.getByRole("region", { name: "Beta issues" });
    expect(beta).toHaveTextContent(/unavailable/i);

    const before = client.http.getProjectIssues.mock.calls.length;
    await user.click(within(page).getByRole("button", { name: "Refresh" }));
    await waitFor(() =>
      expect(client.http.getProjectIssues.mock.calls.length).toBe(before + 2),
    );
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });

  it("shows an unavailable state on a host without the tool methods", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true, supports_issue_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    delete (client.http as Partial<typeof client.http>).getUsage;
    delete (client.http as Partial<typeof client.http>).getProjectPullRequests;
    delete (client.http as Partial<typeof client.http>).getProjectIssues;
    renderApp(client);
    const rootSidebar = await sidebar();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    expect(usage).toHaveTextContent(/unavailable|no usage/i);
    await user.click(within(usage).getByRole("button", { name: "Back" }));

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const pr = await screen.findByRole("region", { name: "Pull requests" });
    expect(pr).toHaveTextContent(/unavailable/i);
    await user.click(within(pr).getByRole("button", { name: "Back" }));

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const issuePage = await screen.findByRole("region", { name: "Issues" });
    expect(issuePage).toHaveTextContent(/unavailable/i);
    expect(dispatched(client, "thread_create")).toHaveLength(0);
  });
});
