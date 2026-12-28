import { createBraidStore } from "@braid/client-runtime";
import type {
  EventEnvelope,
  HostDescriptor,
  Project,
  ProjectIssues,
  ProjectPullRequests,
  ProviderSummary,
  ProviderUpdateCheck,
  Thread,
  Turn,
  UpdateJob,
  UsageSummary,
} from "@braid/protocol-ts";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App, type AppHostManager } from "../app/App";
import { AppProviders } from "../app/providers";
import { translate } from "../lib/i18n";
import { formatTokenCount, formatTokenNumber } from "../lib/usage";
import type { AppUpdateInfo, DesktopEnvironment } from "../platform";
import { makeHostDescriptor } from "./host-fixtures";

const platformHarness = vi.hoisted(() => ({
  mode: "web" as "desktop" | "web",
  getDesktopEnvironment: vi.fn(
    async (): Promise<DesktopEnvironment> => ({
      os: "macos",
      arch: "arm64",
      appleSilicon: false,
    }),
  ),
  checkAppUpdate: vi.fn(async (): Promise<AppUpdateInfo | null> => null),
  downloadAndInstallAppUpdate: vi.fn(
    async (
      onProgress?: (progress: {
        downloaded: number;
        contentLength: number | null;
      }) => void,
    ): Promise<void> => {
      onProgress?.({ downloaded: 1, contentLength: 1 });
    },
  ),
  relaunchApp: vi.fn(async (): Promise<void> => undefined),
}));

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
    getDesktopEnvironment: platformHarness.getDesktopEnvironment,
    checkAppUpdate: platformHarness.checkAppUpdate,
    downloadAndInstallAppUpdate: platformHarness.downloadAndInstallAppUpdate,
    relaunchApp: platformHarness.relaunchApp,
  })),
}));

type AppClient = Parameters<typeof App>[0]["client"];
const HOST_ID = "local-host";

function descriptor(
  capabilities: Partial<HostDescriptor["capabilities"]> = {},
  availableProviders: ProviderSummary[] = [],
): HostDescriptor {
  return makeHostDescriptor({
    host_id: HOST_ID,
    capabilities: { supports_pty: true, ...capabilities },
    available_providers: availableProviders,
  });
}

function analysisProvider(): ProviderSummary {
  return {
    provider_id: "codex",
    display_name: "Codex",
    version: "1.0.0",
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "auto_accept_edits", "auto"],
    },
    models: [
      {
        model_id: "codex-max",
        display_name: "Codex Max",
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ],
  };
}

const ANALYSIS_PROVIDERS = [analysisProvider()];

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
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 10,
    pinned_at: null,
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
      cost_usd: null,
    },
    cost: {
      reported_usd: 0.5,
      reported_turns: 1,
      missing_turns: 3,
    },
    sources: [],
    by_agent: [],
    providers: [
      {
        key: "codex",
        usage: {
          input_tokens: 100,
          output_tokens: 60,
          total_tokens: 160,
          cost_usd: null,
        },
        cost: {
          reported_usd: 0,
          reported_turns: 0,
          missing_turns: 3,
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
        cost: {
          reported_usd: 0.5,
          reported_turns: 1,
          missing_turns: 0,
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
        cost: {
          reported_usd: 0,
          reported_turns: 0,
          missing_turns: 3,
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
          cost_usd: null,
        },
        cost: {
          reported_usd: 0.5,
          reported_turns: 1,
          missing_turns: 3,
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
        cost: {
          reported_usd: 0,
          reported_turns: 0,
          missing_turns: 0,
        },
      },
    ],
    daily: [
      {
        key: "2026-12-15",
        usage: {
          input_tokens: 70,
          output_tokens: 50,
          total_tokens: 120,
          cost_usd: null,
        },
        cost: {
          reported_usd: 0,
          reported_turns: 0,
          missing_turns: 1,
        },
      },
      {
        key: "2026-12-16",
        usage: {
          input_tokens: 50,
          output_tokens: 30,
          total_tokens: 80,
          cost_usd: null,
        },
        cost: {
          reported_usd: 0.5,
          reported_turns: 1,
          missing_turns: 2,
        },
      },
    ],
    weekly: [
      {
        key: "2026-12-14",
        usage: {
          input_tokens: 120,
          output_tokens: 80,
          total_tokens: 200,
          cost_usd: null,
        },
        cost: {
          reported_usd: 0.5,
          reported_turns: 1,
          missing_turns: 3,
        },
      },
    ],
    ...overrides,
  };
}

function usageStat(usage: HTMLElement, label: string): HTMLElement {
  const key = within(usage).getByText(label, { selector: "span" });
  const stat = key.parentElement;
  if (!stat) {
    throw new Error(`missing usage stat ${label}`);
  }
  return stat;
}

function usageTrend(usage: HTMLElement): HTMLElement {
  const heading = within(usage).getByRole("heading", { name: "Trend" });
  const trend = heading.closest("section");
  if (!trend) {
    throw new Error("missing usage trend");
  }
  return trend;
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
      listFs: vi.fn(async (_path?: string) => ({
        current_path: "/worktrees/braid/auth",
        parent_path: null as string | null,
        roots: ["/worktrees/braid/auth"],
        entries: [] as { name: string; path: string; kind: string }[],
      })),
      getProjectPullRequests: vi.fn(async (projectId: string) =>
        pullRequests(projectId, projectId === "proj-a" ? 60 : 0),
      ),
      getProjectIssues: vi.fn(async (projectId: string) =>
        issues(projectId, projectId === "proj-a" ? 60 : 0),
      ),
      prereviewPullRequest: vi.fn(
        async (_projectId: string, _number: number, _runner?: unknown) => ({
          result: {
            risk: "medium",
            summary: "Tighten validation",
            files: ["src/widget.ts"],
            ci_note: "Tests pending",
            focus: ["Cover empty input"],
          },
          provider_id: "codex",
          created_at: 1,
        }),
      ),
      researchIssue: vi.fn(
        async (_projectId: string, _number: number, _runner?: unknown) => ({
          result: {
            feasible: "likely",
            summary: "Small change",
            files: ["src/launch.ts"],
            plan: ["Guard the crash"],
            risks: ["Startup path"],
            split: ["Split parser first"],
            estimate: "small",
          },
          provider_id: "codex",
          created_at: 1,
        }),
      ),
      mergePullRequest: vi.fn(async () => ({ merged: true })),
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
    subagents: [],
    background_tasks: [],
    activities: [],
    agent_team_workers: [],
    agent_team_playbook_runs: [],
    thread_artifacts: [],
    replay_truncated: false,
    turns_truncated: false,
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

/** Selects an existing thread by its sidebar row and waits for its detail. */
async function openThreadRow(
  user: ReturnType<typeof userEvent.setup>,
  sidebarEl: HTMLElement,
  title: string,
): Promise<void> {
  await user.click(within(sidebarEl).getByRole("button", { name: title }));
  await screen.findByRole("heading", { name: title });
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
    platformHarness.getDesktopEnvironment.mockReset();
    platformHarness.getDesktopEnvironment.mockResolvedValue({
      os: "macos",
      arch: "arm64",
      appleSilicon: false,
    });
    platformHarness.checkAppUpdate.mockReset();
    platformHarness.checkAppUpdate.mockResolvedValue(null);
    platformHarness.downloadAndInstallAppUpdate.mockReset();
    platformHarness.downloadAndInstallAppUpdate.mockResolvedValue(undefined);
    platformHarness.relaunchApp.mockReset();
    platformHarness.relaunchApp.mockResolvedValue(undefined);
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
    const second = renderApp(on);
    const secondSidebar = await sidebar();
    expect(
      within(secondSidebar).getByRole("button", { name: "Pull requests" }),
    ).toBeInTheDocument();
    expect(
      within(secondSidebar).getByRole("button", { name: "Issues" }),
    ).toBeInTheDocument();

    const actionGroups = within(secondSidebar).getAllByRole("group", {
      name: "Sidebar actions",
    });
    expect(actionGroups).toHaveLength(1);
    const actionGroup = actionGroups[0];
    const actionButtons = within(actionGroup).getAllByRole("button");
    expect(actionButtons).toHaveLength(5);
    expect(
      actionButtons.map((button) => button.getAttribute("aria-label")),
    ).toEqual(["Pull requests", "Issues", "Usage", "Updates", "Settings"]);
    for (const name of ["Settings", "Pull requests", "Issues", "Usage"]) {
      const button = within(actionGroup).getByRole("button", { name });
      expect(button).toHaveAttribute("title", name);
    }
    const updatesButton = within(actionGroup).getByRole("button", {
      name: "Updates",
    });
    expect(updatesButton).toHaveAttribute("aria-label", "Updates");
    expect(updatesButton.getAttribute("title")).toBeTruthy();
    expect(
      within(actionGroup).queryByRole("button", { name: "Notifications" }),
    ).toBeNull();
    expect(
      within(actionGroup).queryByRole("button", { name: "Approvals" }),
    ).toBeNull();
    for (const button of actionButtons) {
      expect(button.textContent).toBe("");
    }
    second.unmount();

    const allTools = createFakeClient();
    allTools.store.setHostDescriptor(
      HOST_ID,
      descriptor({
        supports_worktree_resources: true,
        supports_pr_sync: true,
        supports_issue_sync: true,
      }),
    );
    renderApp(allTools);
    const thirdSidebar = await sidebar();
    const worktreeButtons = within(
      within(thirdSidebar).getByRole("group", { name: "Sidebar actions" }),
    ).getAllByRole("button");
    expect(
      worktreeButtons.map((button) => button.getAttribute("aria-label")),
    ).toEqual([
      "Worktrees",
      "Pull requests",
      "Issues",
      "Usage",
      "Updates",
      "Settings",
    ]);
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
    await openThreadRow(user, rootSidebar, "Auth refactor");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(await screen.findByTestId("session-context-changes-open"));
    expect(
      await screen.findByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Ask anything/)).toBeInTheDocument();
    expect(
      within(rootSidebar).queryByRole("button", { name: "Back" }),
    ).toBeNull();
    expect(
      within(rootSidebar).queryByRole("button", { name: "Forward" }),
    ).toBeNull();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    expect(usage).toBeInTheDocument();
    expect(
      screen.getByRole("complementary", { name: /projects/i }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    expect(screen.queryByPlaceholderText(/Ask anything/)).toBeNull();
    // The sidebar footer has no history controls; a tool page owns the single
    // workspace Back control.
    expect(
      within(rootSidebar).queryByRole("button", { name: "Back" }),
    ).toBeNull();
    expect(
      within(rootSidebar).queryByRole("button", { name: "Forward" }),
    ).toBeNull();
    expect(screen.getAllByRole("button", { name: "Back" })).toHaveLength(1);

    await user.click(screen.getByRole("button", { name: "Back" }));
    expect(screen.queryByRole("region", { name: "Usage" })).toBeNull();
    expect(
      within(rootSidebar).queryByRole("button", { name: "Back" }),
    ).toBeNull();
    expect(
      within(rootSidebar).queryByRole("button", { name: "Forward" }),
    ).toBeNull();
    expect(
      await screen.findByPlaceholderText(/Ask anything/),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("region", { name: "Workbench panel" }),
    ).toBeInTheDocument();
    expect(
      within(screen.getByRole("region", { name: "Workbench panel" })).getByRole(
        "tab",
        { name: "Review" },
      ),
    ).toHaveAttribute("aria-selected", "true");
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
    await within(usage).findByText("Total tokens");

    expect(
      within(usage).getByRole("button", { name: "Last 30 days" }),
    ).toHaveAttribute("aria-pressed", "true");

    const viewTabs = within(usage).getByRole("tablist", { name: "Usage view" });
    expect(within(viewTabs).getAllByRole("tab")).toHaveLength(3);
    expect(
      within(viewTabs).getByRole("tab", { name: "Overview" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(within(viewTabs).getByRole("tab", { name: "Cost" })).toHaveAttribute(
      "aria-selected",
      "false",
    );
    expect(
      within(viewTabs).getByRole("tab", { name: "Tokens" }),
    ).toHaveAttribute("aria-selected", "false");

    expect(usageStat(usage, "Total tokens")).toHaveTextContent("200 tokens");
    expect(usageStat(usage, "Total tokens")).toHaveTextContent(
      "in 120 · out 80",
    );
    expect(usageStat(usage, "Cost")).toHaveTextContent("$0.50");
    expect(usageStat(usage, "Cost")).toHaveTextContent("reported");
    expect(usageStat(usage, "Cost")).toHaveTextContent("Partial");
    expect(usageStat(usage, "Cost")).toHaveTextContent(
      "1 of 2 providers missing cost",
    );

    expect(
      within(usage).getByRole("heading", { name: "Distribution" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByText("Bars rank tokens · % is share of tokens"),
    ).toBeInTheDocument();

    const providers = within(usage).getByRole("list", { name: "Providers" });
    const codexRow = within(providers).getByText("codex").closest("li");
    expect(codexRow).not.toBeNull();
    expect(codexRow).toHaveTextContent("160 tokens");
    expect(codexRow).toHaveTextContent("Cost unavailable");
    expect(codexRow).toHaveTextContent("80%");
    expect(codexRow).not.toHaveTextContent(/\$/);
    const claudeRow = within(providers).getByText("claude").closest("li");
    expect(claudeRow).not.toBeNull();
    expect(claudeRow).toHaveTextContent("40 tokens");
    expect(claudeRow).toHaveTextContent("$0.50");
    expect(claudeRow).toHaveTextContent("20%");

    const projects = within(usage).getByRole("list", { name: "Projects" });
    const alphaRow = within(projects).getByText("Alpha").closest("li");
    expect(alphaRow).not.toBeNull();
    expect(alphaRow).toHaveTextContent("200 tokens");
    expect(alphaRow).toHaveTextContent("$0.50 reported");
    expect(alphaRow).toHaveTextContent("100%");
    const noProjectRow = within(projects).getByText("No Project").closest("li");
    expect(noProjectRow).not.toBeNull();
    expect(noProjectRow).toHaveTextContent("0 tokens");
    expect(noProjectRow).toHaveTextContent("Cost unavailable");
    expect(noProjectRow).toHaveTextContent("0%");
    for (const heading of ["Providers", "Models", "Projects"]) {
      expect(
        within(usage).getByRole("heading", { name: heading }),
      ).toBeInTheDocument();
    }
    expect(usage).toHaveTextContent(
      "Usage covers the trailing 30 days across every project on this host. Per-group costs are shown only when every included turn reports one; the cost total sums the turns that reported one.",
    );

    client.http.getUsage.mockResolvedValue(
      usageFixture({
        days: 7,
        totals: {
          input_tokens: 12,
          output_tokens: 8,
          total_tokens: 20,
          cost_usd: 0.1,
        },
        cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
        daily: [
          {
            key: "2026-12-16",
            usage: {
              input_tokens: 12,
              output_tokens: 8,
              total_tokens: 20,
              cost_usd: 0.1,
            },
            cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
          },
        ],
        weekly: [
          {
            key: "2026-12-14",
            usage: {
              input_tokens: 12,
              output_tokens: 8,
              total_tokens: 20,
              cost_usd: 0.1,
            },
            cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
          },
        ],
      }),
    );
    await user.click(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(7));
    expect(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    ).toHaveAttribute("aria-pressed", "true");
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("20 tokens"),
    );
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
        cost: { reported_usd: 0, reported_turns: 0, missing_turns: 0 },
        providers: [],
        models: [],
        projects: [],
        daily: [],
        weekly: [],
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });

    expect(await within(usage).findByText(/no usage/i)).toBeInTheDocument();
    expect(
      within(usage).getByText(/Start a session on this host/),
    ).toBeInTheDocument();
    expect(within(usage).queryByText(/NaN/)).toBeNull();
    expect(within(usage).queryByText("Total tokens")).toBeNull();
    expect(within(usage).queryByRole("list", { name: "Providers" })).toBeNull();
    expect(within(usage).queryByRole("list", { name: "Models" })).toBeNull();
    expect(within(usage).queryByRole("list", { name: "Projects" })).toBeNull();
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
    await user.click(within(page).getByRole("button", { name: "Sync" }));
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
    await user.click(within(page).getByRole("button", { name: "Sync" }));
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
    expect(usage).toHaveTextContent("Usage is unavailable on this host.");
    expect(usage).toHaveTextContent(/does not expose usage reporting/i);
    expect(
      within(usage).queryByRole("button", { name: "Try again" }),
    ).toBeNull();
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

  it("switches usage between Cost and Tokens views while keeping period controls", async () => {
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
    await within(usage).findByText("Total tokens");

    const viewTabs = within(usage).getByRole("tablist", { name: "Usage view" });
    expect(within(viewTabs).getAllByRole("tab")).toHaveLength(3);
    expect(
      within(viewTabs).getByRole("tab", { name: "Overview" }),
    ).toHaveAttribute("aria-selected", "true");
    const costTab = within(viewTabs).getByRole("tab", { name: "Cost" });
    const tokensTab = within(viewTabs).getByRole("tab", { name: "Tokens" });
    expect(costTab).toBeInTheDocument();
    expect(tokensTab).toBeInTheDocument();

    // Period controls remain unchanged.
    expect(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("button", { name: "Last 30 days" }),
    ).toBeInTheDocument();
    expect(
      within(usage).getByRole("button", { name: "Last 90 days" }),
    ).toBeInTheDocument();

    // Cost view: hero shows reported partial cost, hides the token total.
    await user.click(costTab);
    expect(costTab).toHaveAttribute("aria-selected", "true");
    expect(
      within(viewTabs).getByRole("tab", { name: "Overview" }),
    ).toHaveAttribute("aria-selected", "false");
    expect(usageStat(usage, "Cost")).toHaveTextContent("$0.50");
    expect(usageStat(usage, "Cost")).toHaveTextContent("reported");
    expect(usageStat(usage, "Cost")).toHaveTextContent("Partial");
    expect(usageStat(usage, "Cost")).toHaveTextContent(
      "1 of 2 providers missing cost",
    );
    expect(usageStat(usage, "Cost")).not.toHaveTextContent(
      "All 2 providers reported a cost",
    );
    expect(within(usage).queryByText("Total tokens")).toBeNull();
    expect(
      within(usage).getByText(
        "Bars rank reported cost · % is share of reported cost · missing rows have no bar",
      ),
    ).toBeInTheDocument();
    const costTrend = usageTrend(usage);
    expect(costTrend).toHaveTextContent("Daily cost · Dec 15–16");
    expect(costTrend).toHaveTextContent(
      "Bars sum only the turns that reported a cost; zero-dollar buckets have no bar height.",
    );
    expect(
      within(costTrend).getByTitle("Dec 15 · 120 tokens · cost unavailable"),
    ).toHaveClass("border-dashed");
    expect(
      within(costTrend).getByTitle(
        "Dec 16 · 80 tokens · $0.50 reported (2 missing)",
      ),
    ).toHaveClass("border-warning");

    const providers = within(usage).getByRole("list", { name: "Providers" });
    const codexRow = within(providers).getByText("codex").closest("li");
    expect(codexRow).not.toBeNull();
    expect(codexRow).toHaveTextContent("Cost unavailable");
    expect(codexRow).toHaveTextContent("160 tokens");
    expect(codexRow).toHaveTextContent("—");
    expect(codexRow?.querySelector("[style*='width']")).toBeNull();
    expect(
      within(codexRow as HTMLElement).getByText("Cost unavailable"),
    ).toHaveClass("text-warning");
    const claudeRow = within(providers).getByText("claude").closest("li");
    expect(claudeRow).not.toBeNull();
    expect(claudeRow).toHaveTextContent("$0.50");
    expect(claudeRow).toHaveTextContent("40 tokens");
    expect(claudeRow).toHaveTextContent("100%");
    expect(claudeRow?.querySelector("[style*='width']")).not.toBeNull();

    const projects = within(usage).getByRole("list", { name: "Projects" });
    const alphaRow = within(projects).getByText("Alpha").closest("li");
    expect(alphaRow).not.toBeNull();
    expect(alphaRow).toHaveTextContent("$0.50 reported");
    expect(alphaRow).toHaveTextContent("200 tokens");
    expect(alphaRow).toHaveTextContent("100%");
    const noProjectRow = within(projects).getByText("No Project").closest("li");
    expect(noProjectRow).not.toBeNull();
    expect(noProjectRow).toHaveTextContent("Cost unavailable");
    expect(noProjectRow).toHaveTextContent("0 tokens");
    expect(noProjectRow).toHaveTextContent("—");

    // Tokens view: rows show tokens, hide every cost figure.
    await user.click(tokensTab);
    expect(tokensTab).toHaveAttribute("aria-selected", "true");
    expect(costTab).toHaveAttribute("aria-selected", "false");
    expect(usageStat(usage, "Total tokens")).toHaveTextContent("200 tokens");
    expect(within(usage).queryByText("Cost", { selector: "span" })).toBeNull();
    expect(within(usage).queryByText("$0.50", { exact: false })).toBeNull();
    expect(within(usage).queryByText("Cost unavailable")).toBeNull();
    expect(within(usage).queryByText("Partial")).toBeNull();
    expect(
      within(usage).getByText("Bars rank tokens · % is share of tokens"),
    ).toBeInTheDocument();
    expect(usageTrend(usage)).toHaveTextContent("Daily tokens · Dec 15–16");

    const providersTokens = within(usage).getByRole("list", {
      name: "Providers",
    });
    const codexTokens = within(providersTokens)
      .getByText("codex")
      .closest("li");
    expect(codexTokens).not.toBeNull();
    expect(codexTokens).toHaveTextContent("160 tokens");
    expect(codexTokens).toHaveTextContent("in 100 · out 60");
    expect(codexTokens).toHaveTextContent("80%");
    expect(codexTokens).not.toHaveTextContent("Cost unavailable");
    const claudeTokens = within(providersTokens)
      .getByText("claude")
      .closest("li");
    expect(claudeTokens).not.toBeNull();
    expect(claudeTokens).toHaveTextContent("40 tokens");
    expect(claudeTokens).toHaveTextContent("in 20 · out 20");
    expect(claudeTokens).toHaveTextContent("20%");
    expect(claudeTokens).not.toHaveTextContent("$0.50");

    const projectsTokens = within(usage).getByRole("list", {
      name: "Projects",
    });
    const alphaTokens = within(projectsTokens).getByText("Alpha").closest("li");
    expect(alphaTokens).not.toBeNull();
    expect(alphaTokens).toHaveTextContent("200 tokens");
    expect(alphaTokens).toHaveTextContent("in 120 · out 80");
    expect(alphaTokens).toHaveTextContent("100%");
    expect(alphaTokens).not.toHaveTextContent("$0.50");
    const noProjectTokens = within(projectsTokens)
      .getByText("No Project")
      .closest("li");
    expect(noProjectTokens).not.toBeNull();
    expect(noProjectTokens).toHaveTextContent("0 tokens");
    expect(noProjectTokens).toHaveTextContent("in 0 · out 0");
    expect(noProjectTokens).toHaveTextContent("0%");

    // Switching period still works (no new fetch contract change).
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        days: 7,
        totals: {
          input_tokens: 12,
          output_tokens: 8,
          total_tokens: 20,
          cost_usd: 0.1,
        },
        cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
        daily: [
          {
            key: "2026-12-16",
            usage: {
              input_tokens: 12,
              output_tokens: 8,
              total_tokens: 20,
              cost_usd: 0.1,
            },
            cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
          },
        ],
        weekly: [
          {
            key: "2026-12-14",
            usage: {
              input_tokens: 12,
              output_tokens: 8,
              total_tokens: 20,
              cost_usd: 0.1,
            },
            cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
          },
        ],
      }),
    );
    await user.click(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(7));
    expect(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    ).toHaveAttribute("aria-pressed", "true");
    await waitFor(() =>
      expect(usageStat(usage, "Total tokens")).toHaveTextContent("20 tokens"),
    );
  });

  it("reports partial and complete cost totals in the hero", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");

    const partialStat = usageStat(usage, "Cost");
    expect(partialStat).toHaveTextContent("$0.50");
    expect(partialStat).toHaveTextContent("reported");
    expect(partialStat).toHaveTextContent("Partial");
    expect(partialStat).toHaveTextContent("1 of 2 providers missing cost");
    expect(partialStat).not.toHaveTextContent("Unavailable");
    expect(partialStat).not.toHaveTextContent(
      "All 2 providers reported a cost",
    );

    const providers = [
      {
        key: "codex",
        usage: {
          input_tokens: 100,
          output_tokens: 60,
          total_tokens: 160,
          cost_usd: 0.4,
        },
        cost: { reported_usd: 0.4, reported_turns: 1, missing_turns: 0 },
      },
      {
        key: "claude",
        usage: {
          input_tokens: 20,
          output_tokens: 20,
          total_tokens: 40,
          cost_usd: 0.1,
        },
        cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
      },
    ];
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        totals: {
          input_tokens: 120,
          output_tokens: 80,
          total_tokens: 200,
          cost_usd: 0.5,
        },
        cost: { reported_usd: 0.5, reported_turns: 1, missing_turns: 0 },
        providers,
      }),
    );
    await user.click(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(7));
    await waitFor(() =>
      expect(usageStat(usage, "Cost")).toHaveTextContent(
        "All 2 providers reported a cost",
      ),
    );
    const completeStat = usageStat(usage, "Cost");
    expect(completeStat).toHaveTextContent("$0.50");
    expect(completeStat).not.toHaveTextContent("Partial");
    expect(completeStat).not.toHaveTextContent("missing cost");

    client.http.getUsage.mockResolvedValue(
      usageFixture({
        days: 90,
        totals: {
          input_tokens: 120,
          output_tokens: 80,
          total_tokens: 200,
          cost_usd: null,
        },
        cost: { reported_usd: 0, reported_turns: 0, missing_turns: 5 },
        providers: [
          {
            key: "codex",
            usage: {
              input_tokens: 100,
              output_tokens: 60,
              total_tokens: 160,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 2 },
          },
          {
            key: "claude",
            usage: {
              input_tokens: 20,
              output_tokens: 20,
              total_tokens: 40,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 3 },
          },
        ],
      }),
    );
    await user.click(
      within(usage).getByRole("button", { name: "Last 90 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(90));
    await waitFor(() =>
      expect(usageStat(usage, "Cost")).toHaveTextContent("Unavailable"),
    );
    const unavailableStat = usageStat(usage, "Cost");
    expect(unavailableStat).toHaveTextContent("2 of 2 providers missing cost");
    expect(unavailableStat).not.toHaveTextContent("Partial");
  });

  it("shows a zero reported cost total when a provider reports zero cost", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        totals: {
          input_tokens: 120,
          output_tokens: 80,
          total_tokens: 200,
          cost_usd: null,
        },
        cost: { reported_usd: 0, reported_turns: 3, missing_turns: 4 },
        providers: [
          {
            key: "opencode",
            usage: {
              input_tokens: 100,
              output_tokens: 60,
              total_tokens: 160,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 3, missing_turns: 0 },
          },
          {
            key: "claude",
            usage: {
              input_tokens: 20,
              output_tokens: 20,
              total_tokens: 40,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 4 },
          },
        ],
        daily: [
          {
            key: "2026-12-15",
            usage: {
              input_tokens: 70,
              output_tokens: 50,
              total_tokens: 120,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 3, missing_turns: 0 },
          },
          {
            key: "2026-12-16",
            usage: {
              input_tokens: 50,
              output_tokens: 30,
              total_tokens: 80,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 4 },
          },
        ],
        weekly: [
          {
            key: "2026-12-14",
            usage: {
              input_tokens: 120,
              output_tokens: 80,
              total_tokens: 200,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 3, missing_turns: 4 },
          },
        ],
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");

    const zeroReportedStat = usageStat(usage, "Cost");
    expect(zeroReportedStat).toHaveTextContent("$0.00");
    expect(zeroReportedStat).toHaveTextContent("reported");
    expect(zeroReportedStat).toHaveTextContent("Partial");
    expect(zeroReportedStat).toHaveTextContent("1 of 2 providers missing cost");
    expect(zeroReportedStat).not.toHaveTextContent("Unavailable");

    await user.click(within(usage).getByRole("tab", { name: "Cost" }));
    expect(usage).toHaveTextContent("Reported cost is $0.00 for this period.");
  });

  it("states that no cost was reported when the trend has no reported values", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        cost: { reported_usd: 0, reported_turns: 0, missing_turns: 5 },
        daily: [
          {
            key: "2026-12-16",
            usage: {
              input_tokens: 120,
              output_tokens: 80,
              total_tokens: 200,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 5 },
          },
        ],
        weekly: [
          {
            key: "2026-12-14",
            usage: {
              input_tokens: 120,
              output_tokens: 80,
              total_tokens: 200,
              cost_usd: null,
            },
            cost: { reported_usd: 0, reported_turns: 0, missing_turns: 5 },
          },
        ],
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    await user.click(within(usage).getByRole("tab", { name: "Cost" }));

    expect(usage).toHaveTextContent("No cost was reported in this period.");
    expect(usage).not.toHaveTextContent(
      "Reported cost is $0.00 for this period.",
    );
  });

  it("renders usage from an older host payload without cost coverage or trend buckets", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    const legacy = {
      days: 30,
      totals: {
        input_tokens: 120,
        output_tokens: 80,
        total_tokens: 200,
        cost_usd: null,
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
      ],
    } as unknown as UsageSummary;
    client.http.getUsage.mockResolvedValue(legacy);
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(30));
    await within(usage).findByText("Total tokens");

    expect(usageStat(usage, "Total tokens")).toHaveTextContent("200 tokens");
    expect(usageStat(usage, "Cost")).toHaveTextContent("$0.50");
    expect(usageStat(usage, "Cost")).toHaveTextContent("reported");
    expect(usageStat(usage, "Cost")).toHaveTextContent("Partial");
    expect(usageStat(usage, "Cost")).toHaveTextContent(
      "1 of 2 providers missing cost",
    );
    expect(within(usage).queryByRole("heading", { name: "Trend" })).toBeNull();
    const providers = within(usage).getByRole("list", { name: "Providers" });
    const codexRow = within(providers).getByText("codex").closest("li");
    expect(codexRow).toHaveTextContent("Cost unavailable");
    const claudeRow = within(providers).getByText("claude").closest("li");
    expect(claudeRow).toHaveTextContent("$0.50");

    await user.click(within(usage).getByRole("tab", { name: "Cost" }));
    expect(usageStat(usage, "Cost")).toHaveTextContent("$0.50");
    expect(usageStat(usage, "Cost")).toHaveTextContent("Partial");
    expect(
      within(usage).getByRole("list", { name: "Providers" }),
    ).toHaveTextContent("$0.50");
    expect(usage).not.toHaveTextContent(/NaN/);
  });

  it("defaults trend granularity by period and supports Daily/Weekly overrides", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");

    const dailyTrend = usageTrend(usage);
    expect(dailyTrend).toHaveTextContent("Daily tokens · Dec 15–16");
    expect(within(dailyTrend).getByText("Dec 15")).toBeInTheDocument();
    expect(within(dailyTrend).getByText("Dec 16")).toBeInTheDocument();
    expect(
      within(dailyTrend).getByTitle("Dec 15 · 120 tokens · cost unavailable"),
    ).toBeInTheDocument();
    expect(
      within(dailyTrend).getByTitle(
        "Dec 16 · 80 tokens · $0.50 reported (2 missing)",
      ),
    ).toBeInTheDocument();

    let granularityTabs = within(dailyTrend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Daily" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(granularityTabs).getByRole("tab", { name: "Weekly" }),
    ).toHaveAttribute("aria-selected", "false");

    await user.click(
      within(granularityTabs).getByRole("tab", { name: "Weekly" }),
    );
    const weeklyTrend = usageTrend(usage);
    expect(weeklyTrend).toHaveTextContent("Weekly tokens · Dec 15–16");
    expect(within(weeklyTrend).getByText("Dec 15–16")).toBeInTheDocument();
    expect(
      within(weeklyTrend).getByTitle(
        "Dec 15–16 · 200 tokens · $0.50 reported (3 missing)",
      ),
    ).toBeInTheDocument();
    granularityTabs = within(weeklyTrend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Daily" }),
    ).toHaveAttribute("aria-selected", "false");
    expect(
      within(granularityTabs).getByRole("tab", { name: "Weekly" }),
    ).toHaveAttribute("aria-selected", "true");

    // A period change resets the override to auto: 7 days defaults to Daily.
    await user.click(
      within(usage).getByRole("button", { name: "Last 7 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(7));
    await waitFor(() =>
      expect(
        within(usage).getByRole("heading", { name: "Trend" }),
      ).toBeInTheDocument(),
    );
    let trend = usageTrend(usage);
    granularityTabs = within(trend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Daily" }),
    ).toHaveAttribute("aria-selected", "true");

    // 90 days defaults to Weekly, and the user can override back to Daily.
    await user.click(
      within(usage).getByRole("button", { name: "Last 90 days" }),
    );
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(90));
    await waitFor(() =>
      expect(
        within(usage).getByRole("heading", { name: "Trend" }),
      ).toBeInTheDocument(),
    );
    trend = usageTrend(usage);
    granularityTabs = within(trend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Weekly" }),
    ).toHaveAttribute("aria-selected", "true");
    await user.click(
      within(granularityTabs).getByRole("tab", { name: "Daily" }),
    );
    trend = usageTrend(usage);
    granularityTabs = within(trend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Daily" }),
    ).toHaveAttribute("aria-selected", "true");

    // Selecting the period again resets even an explicit override to auto.
    await user.click(
      within(usage).getByRole("button", { name: "Last 90 days" }),
    );
    trend = usageTrend(usage);
    granularityTabs = within(trend).getByRole("tablist", {
      name: "Usage trend granularity",
    });
    expect(
      within(granularityTabs).getByRole("tab", { name: "Weekly" }),
    ).toHaveAttribute("aria-selected", "true");
  });

  it("abbreviates token counts compactly in the UI", async () => {
    expect(formatTokenNumber(200)).toBe("200");
    expect(formatTokenNumber(670_000)).toBe("670K");
    expect(formatTokenNumber(3_080_000)).toBe("3.08M");
    expect(formatTokenNumber(12_430_000)).toBe("12.43M");
    expect(formatTokenNumber(Number.NaN)).toBe("0");
    expect(formatTokenNumber(-10)).toBe("0");
    expect(formatTokenCount(12_430_000)).toBe("12.43M tokens");
    expect(
      formatTokenCount(12_430_000, (source, vars) =>
        translate("zh", source, vars),
      ),
    ).toBe("12.43M 个 Token");

    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getUsage.mockResolvedValue(
      usageFixture({
        totals: {
          input_tokens: 8_640_000,
          output_tokens: 3_790_000,
          total_tokens: 12_430_000,
          cost_usd: null,
        },
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    const total = usageStat(usage, "Total tokens");
    expect(total).toHaveTextContent("12.43M tokens");
    expect(total).toHaveTextContent("in 8.64M · out 3.79M");
  });

  it("retries a failed usage read from the unavailable state", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.getUsage.mockRejectedValueOnce(new Error("usage read failed"));
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    const usage = await screen.findByRole("region", { name: "Usage" });
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledWith(30));

    expect(
      await within(usage).findByText("Usage is unavailable on this host."),
    ).toBeInTheDocument();
    const retry = within(usage).getByRole("button", { name: "Try again" });
    await user.click(retry);
    await waitFor(() => expect(client.http.getUsage).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(
        within(usage).queryByText("Usage is unavailable on this host."),
      ).toBeNull(),
    );
    expect(usageStat(usage, "Total tokens")).toHaveTextContent("200 tokens");
  });

  it("filters, sorts and narrows pull requests client-side with toolbar controls", async () => {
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
      async (projectId: string) => {
        if (projectId === "proj-a") {
          return {
            project_id: projectId,
            unavailable: false,
            pull_requests: [
              {
                number: 1,
                title: "Zebra fix",
                state: "open",
                head_branch: "z",
                base_branch: "main",
                url: "https://github.com/acme/proj-a/pull/1",
              },
              {
                number: 2,
                title: "alpha feature",
                state: "open",
                head_branch: "a",
                base_branch: "main",
                url: "https://github.com/acme/proj-a/pull/2",
              },
            ],
          };
        }
        return {
          project_id: projectId,
          unavailable: false,
          pull_requests: [
            {
              number: 3,
              title: "Beta only",
              state: "open",
              head_branch: "b",
              base_branch: "main",
              url: "https://github.com/acme/proj-b/pull/3",
            },
          ],
        };
      },
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    await waitFor(() =>
      expect(client.http.getProjectPullRequests).toHaveBeenCalledWith("proj-a"),
    );
    await waitFor(() =>
      expect(client.http.getProjectPullRequests).toHaveBeenCalledWith("proj-b"),
    );

    const search = within(page).getByRole("searchbox", {
      name: "Search pull requests",
    });
    const sort = within(page).getByRole("combobox", {
      name: "Sort pull requests",
    });
    const filter = within(page).getByRole("button", {
      name: "Filter projects",
    });
    expect(search).toBeInTheDocument();
    expect(
      within(sort).getByRole("option", { name: "Recent" }),
    ).toBeInTheDocument();
    expect(
      within(sort).getByRole("option", { name: "Title" }),
    ).toBeInTheDocument();
    await user.click(filter);
    const filterList = within(page).getByRole("listbox", {
      name: "Filter projects",
    });
    expect(
      within(filterList).getByRole("option", { name: /All projects/ }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      within(filterList).getByRole("option", { name: /Alpha/ }),
    ).toBeInTheDocument();
    expect(
      within(filterList).getByRole("option", { name: /Beta/ }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    // Sort by Title (alphabetical within each project).
    await user.selectOptions(sort, "Title");
    const alpha = screen.getByRole("region", { name: "Alpha pull requests" });
    const alphaTitles = within(alpha)
      .getAllByRole("link")
      .map((el) => el.textContent ?? "");
    expect(alphaTitles[0]).toMatch(/alpha feature/i);
    expect(alphaTitles[1]).toMatch(/Zebra fix/i);

    // Case-insensitive title filter.
    await user.type(search, "ALPHA");
    expect(
      screen.getByRole("region", { name: "Alpha pull requests" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("region", { name: "Beta pull requests" }),
    ).toBeNull();
    expect(
      within(
        screen.getByRole("region", { name: "Alpha pull requests" }),
      ).getByRole("link", { name: /alpha feature/i }),
    ).toBeInTheDocument();
    expect(
      within(
        screen.getByRole("region", { name: "Alpha pull requests" }),
      ).queryByRole("link", { name: /Zebra fix/i }),
    ).toBeNull();

    // No matching pull requests (projects present but filters exclude everything).
    await user.clear(search);
    await user.type(search, "zzzz-no-match");
    expect(screen.getByText("No matching pull requests.")).toBeInTheDocument();
    expect(screen.queryByText("No projects to read.")).toBeNull();

    // Project filter hides other project sections without new fetch.
    await user.clear(search);
    const callsBefore = client.http.getProjectPullRequests.mock.calls.length;
    await user.click(
      within(page).getByRole("button", { name: "Filter projects" }),
    );
    await user.click(
      within(
        within(page).getByRole("listbox", { name: "Filter projects" }),
      ).getByRole("option", { name: /Beta/ }),
    );
    expect(
      screen.queryByRole("region", { name: "Alpha pull requests" }),
    ).toBeNull();
    expect(
      screen.getByRole("region", { name: "Beta pull requests" }),
    ).toBeInTheDocument();
    expect(client.http.getProjectPullRequests.mock.calls.length).toBe(
      callsBefore,
    );

    // External link safety: the app's session link opener owns navigation, so
    // the anchor keeps its hardened fallback attributes without target=_blank.
    const link = within(
      screen.getByRole("region", { name: "Beta pull requests" }),
    ).getByRole("link", { name: /Beta only/i });
    expect(link).toHaveAttribute(
      "href",
      "https://github.com/acme/proj-b/pull/3",
    );
    expect(link).not.toHaveAttribute("target");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });

  it("finds a pull request match beyond the render cap and still caps rendered rows", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockImplementation(
      async (projectId: string) => ({
        project_id: projectId,
        unavailable: false,
        pull_requests: Array.from({ length: 60 }, (_, index) => ({
          number: 100 + index,
          title:
            index === 50 ? "Beyond the cap zebra" : `Pull request ${index}`,
          state: "open",
          head_branch: `feature/${index}`,
          base_branch: "main",
          url: `https://github.com/acme/${projectId}/pull/${100 + index}`,
        })),
      }),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    const alpha = await screen.findByRole("region", {
      name: "Alpha pull requests",
    });
    expect(within(alpha).getAllByRole("article")).toHaveLength(50);

    // The only match sits at index 50, past the per-project render cap.
    await user.type(
      within(page).getByRole("searchbox", { name: "Search pull requests" }),
      "zebra",
    );
    expect(within(page).queryByText("No matching pull requests.")).toBeNull();
    const filtered = screen.getByRole("region", {
      name: "Alpha pull requests",
    });
    expect(
      within(filtered).getByRole("link", { name: /Beyond the cap zebra/ }),
    ).toBeInTheDocument();
    const rows = within(filtered).getAllByRole("article");
    expect(rows).toHaveLength(1);
    expect(rows.length).toBeLessThanOrEqual(50);
  });

  it("shows no-projects empty state for pull requests when there are no projects", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([]);
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    expect(
      await within(page).findByText("No projects to read."),
    ).toBeInTheDocument();
    expect(within(page).queryByText("No matching pull requests.")).toBeNull();
  });

  it("filters, sorts and narrows issues client-side with toolbar controls", async () => {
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
      async (projectId: string) => {
        if (projectId === "proj-a") {
          return {
            project_id: projectId,
            unavailable: false,
            issues: [
              {
                number: 1,
                title: "Zebra bug",
                labels: [],
                url: "https://github.com/acme/proj-a/issues/1",
              },
              {
                number: 2,
                title: "alpha crash",
                labels: [],
                url: "https://github.com/acme/proj-a/issues/2",
              },
            ],
          };
        }
        return {
          project_id: projectId,
          unavailable: false,
          issues: [
            {
              number: 3,
              title: "Beta only",
              labels: [],
              url: "https://github.com/acme/proj-b/issues/3",
            },
          ],
        };
      },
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

    const search = within(page).getByRole("searchbox", {
      name: "Search issues",
    });
    const sort = within(page).getByRole("combobox", { name: "Sort issues" });
    const filter = within(page).getByRole("button", {
      name: "Filter projects",
    });
    expect(
      within(sort).getByRole("option", { name: "Recent" }),
    ).toBeInTheDocument();
    expect(
      within(sort).getByRole("option", { name: "Title" }),
    ).toBeInTheDocument();
    await user.click(filter);
    const filterList = within(page).getByRole("listbox", {
      name: "Filter projects",
    });
    expect(
      within(filterList).getByRole("option", { name: /All projects/ }),
    ).toHaveAttribute("aria-selected", "true");
    await user.keyboard("{Escape}");

    await user.selectOptions(sort, "Title");
    const alpha = screen.getByRole("region", { name: "Alpha issues" });
    const alphaTitles = within(alpha)
      .getAllByRole("link")
      .map((el) => el.textContent ?? "");
    expect(alphaTitles[0]).toMatch(/alpha crash/i);
    expect(alphaTitles[1]).toMatch(/Zebra bug/i);

    await user.type(search, "ALPHA");
    expect(screen.queryByRole("region", { name: "Beta issues" })).toBeNull();
    expect(
      within(screen.getByRole("region", { name: "Alpha issues" })).queryByRole(
        "link",
        { name: /Zebra bug/i },
      ),
    ).toBeNull();

    await user.clear(search);
    await user.type(search, "zzzz-no-match");
    expect(screen.getByText("No matching issues.")).toBeInTheDocument();
    expect(screen.queryByText("No projects to read.")).toBeNull();

    await user.clear(search);
    const callsBefore = client.http.getProjectIssues.mock.calls.length;
    await user.click(
      within(page).getByRole("button", { name: "Filter projects" }),
    );
    await user.click(
      within(
        within(page).getByRole("listbox", { name: "Filter projects" }),
      ).getByRole("option", { name: /Beta/ }),
    );
    expect(screen.queryByRole("region", { name: "Alpha issues" })).toBeNull();
    expect(
      screen.getByRole("region", { name: "Beta issues" }),
    ).toBeInTheDocument();
    expect(client.http.getProjectIssues.mock.calls.length).toBe(callsBefore);

    const link = within(
      screen.getByRole("region", { name: "Beta issues" }),
    ).getByRole("link", { name: /Beta only/i });
    expect(link).toHaveAttribute(
      "href",
      "https://github.com/acme/proj-b/issues/3",
    );
    expect(link).not.toHaveAttribute("target");
    expect(link).toHaveAttribute("rel", "noopener noreferrer");
  });

  it("shows no-projects empty state for issues when there are no projects", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_issue_sync: true }),
    );
    client.http.listProjects.mockResolvedValue([]);
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const page = await screen.findByRole("region", { name: "Issues" });
    expect(
      await within(page).findByText("No projects to read."),
    ).toBeInTheDocument();
    expect(within(page).queryByText("No matching issues.")).toBeNull();
  });
});

describe("PR and issue workflow", () => {
  it("offers a custom project switcher with keyboard navigation and unavailable state", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }, ANALYSIS_PROVIDERS),
    );
    client.http.listProjects.mockResolvedValue([
      project("proj-a", "Alpha"),
      project("proj-b", "Beta"),
    ]);
    client.http.getProjectPullRequests.mockImplementation(
      async (projectId: string) =>
        projectId === "proj-a"
          ? pullRequests(projectId, 2)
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
    const page = await screen.findByRole("region", { name: "Pull requests" });
    await screen.findByRole("region", { name: "Alpha pull requests" });

    const trigger = within(page).getByRole("button", {
      name: "Filter projects",
    });
    expect(trigger).toHaveAttribute("aria-haspopup", "listbox");
    expect(trigger).toHaveTextContent("All projects");
    expect(trigger).toHaveTextContent("2");

    await user.click(trigger);
    const list = within(page).getByRole("listbox", {
      name: "Filter projects",
    });
    expect(within(list).getAllByRole("option")).toHaveLength(3);
    expect(
      within(list).getByRole("option", { name: /All projects/ }),
    ).toHaveAttribute("aria-selected", "true");
    const betaOption = within(list).getByRole("option", { name: /Beta/ });
    expect(betaOption).toHaveTextContent("403");
    expect(betaOption).toHaveTextContent("Unavailable");

    await user.keyboard("{ArrowDown}{ArrowDown}{Enter}");
    expect(within(page).queryByRole("listbox")).toBeNull();
    expect(
      screen.queryByRole("region", { name: "Alpha pull requests" }),
    ).toBeNull();
    expect(
      screen.getByRole("region", { name: "Beta pull requests" }),
    ).toHaveTextContent(/unavailable/i);
    expect(
      within(page).getByRole("button", { name: "Filter projects" }),
    ).toHaveTextContent("Beta");

    // Escape closes, then an outside press also closes.
    await user.click(
      within(page).getByRole("button", { name: "Filter projects" }),
    );
    expect(
      within(page).getByRole("listbox", { name: "Filter projects" }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
    expect(within(page).queryByRole("listbox")).toBeNull();
    await user.click(
      within(page).getByRole("button", { name: "Filter projects" }),
    );
    await user.click(document.body);
    expect(within(page).queryByRole("listbox")).toBeNull();
  });

  it("syncs with a spinning busy state instead of a plain refresh", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }, ANALYSIS_PROVIDERS),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockResolvedValue(
      pullRequests("proj-a", 1),
    );
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    await screen.findByRole("region", { name: "Alpha pull requests" });

    let release: (value: ProjectPullRequests) => void = () => {};
    client.http.getProjectPullRequests.mockImplementationOnce(
      () =>
        new Promise<ProjectPullRequests>((resolve) => {
          release = resolve;
        }),
    );
    const syncButton = within(page).getByRole("button", { name: "Sync" });
    await user.click(syncButton);
    await waitFor(() =>
      expect(syncButton).toHaveAttribute("aria-busy", "true"),
    );
    expect(syncButton.querySelector(".braid-status-spin")).not.toBeNull();
    release(pullRequests("proj-a", 1));
    await waitFor(() => expect(syncButton).not.toHaveAttribute("aria-busy"));
  });

  it("runs pre-review with the effective runner and keeps cached results viewable", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }, ANALYSIS_PROVIDERS),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockResolvedValue({
      project_id: "proj-a",
      unavailable: false,
      pull_requests: [
        {
          number: 51,
          title: "Fix checkout",
          state: "open",
          head_branch: "feature/checkout",
          base_branch: "main",
          url: "https://github.com/acme/proj-a/pull/51",
        },
      ],
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const card = await within(
      await screen.findByRole("region", { name: "Alpha pull requests" }),
    ).findByRole("article");

    await user.click(within(card).getByRole("button", { name: "Pre-review" }));
    await waitFor(() =>
      expect(client.http.prereviewPullRequest).toHaveBeenCalledWith(
        "proj-a",
        51,
        {
          provider_id: "codex",
          model_id: "codex-max",
          reasoning_effort: "medium",
        },
      ),
    );
    const viewButton = await within(card).findByRole("button", {
      name: "View pre-review",
    });
    expect(within(card).getByText("Pre-reviewed")).toBeInTheDocument();

    await user.click(viewButton);
    const detail = await screen.findByTestId("pre-review-screen");
    const result = within(detail).getByTestId("pre-review-result");
    expect(result).toHaveTextContent("Risk: medium");
    expect(result).toHaveTextContent("Tighten validation");
    expect(result).toHaveTextContent("src/widget.ts");
    expect(result).toHaveTextContent("Tests pending");
    expect(result).toHaveTextContent("Cover empty input");
    expect(within(detail).getByTestId("tool-timeline")).toHaveTextContent(
      "Pre-review complete",
    );
    expect(
      within(detail)
        .getByTestId("tool-timeline")
        .querySelector('[data-milestone="true"]'),
    ).not.toBeNull();

    await user.click(
      within(detail).getByRole("button", { name: "Back to list" }),
    );
    const listPage = await screen.findByRole("region", {
      name: "Pull requests",
    });
    await user.click(
      within(listPage).getByRole("button", { name: "Pre-reviewed" }),
    );
    expect(screen.getByText(/Fix checkout/)).toBeInTheDocument();
    await user.click(
      within(listPage).getByRole("button", { name: "Needs pre-review" }),
    );
    expect(
      await within(listPage).findByText("No matching pull requests."),
    ).toBeInTheDocument();
    await user.click(within(listPage).getByRole("button", { name: "All" }));

    // Removing the host's providers disables new analysis while the cached
    // result stays readable.
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true }, []),
    );
    const banner = await within(listPage).findByTestId(
      "analysis-unavailable-banner",
    );
    expect(banner).toHaveTextContent(
      "Pre-review and review analysis need an analysis runner.",
    );
    const cachedCard = within(listPage).getByRole("article");
    expect(
      within(cachedCard).getByRole("button", { name: "Pre-review" }),
    ).toBeDisabled();
    await user.click(
      within(cachedCard).getByRole("button", { name: "View pre-review" }),
    );
    expect(await screen.findByTestId("pre-review-result")).toHaveTextContent(
      "Tighten validation",
    );
  });

  it("creates a review session, comment draft, derived issue and closes a linked issue on merge", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor(
        { supports_pr_sync: true, supports_issue_sync: true },
        ANALYSIS_PROVIDERS,
      ),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockResolvedValue({
      project_id: "proj-a",
      unavailable: false,
      pull_requests: [
        {
          number: 51,
          title: "Fix login",
          state: "open",
          head_branch: "fix/issue-7",
          base_branch: "main",
          url: "https://github.com/acme/proj-a/pull/51",
        },
      ],
    });
    client.http.getProjectIssues.mockResolvedValue({
      project_id: "proj-a",
      unavailable: false,
      issues: [
        {
          number: 7,
          title: "Crash on launch",
          labels: ["bug"],
          url: "https://github.com/acme/proj-a/issues/7",
        },
      ],
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    await screen.findByRole("region", { name: "Alpha pull requests" });
    const card = within(
      screen.getByRole("region", { name: "Alpha pull requests" }),
    ).getByRole("article");
    expect(card).toHaveTextContent("From Issue #7");

    await user.click(within(card).getByRole("button", { name: "Pre-review" }));
    await within(card).findByRole("button", { name: "View pre-review" });
    await user.click(
      within(card).getByRole("button", { name: "Open review session" }),
    );
    const session = await screen.findByTestId("review-session-screen");
    expect(session).toHaveTextContent("review/pr-51");
    expect(session).toHaveTextContent("Cover empty input");

    await user.click(
      within(session).getByRole("button", { name: "Generate comment draft" }),
    );
    const draft = within(session).getByLabelText(
      "Comment draft",
    ) as HTMLTextAreaElement;
    expect(draft.value).toContain("Cover empty input");
    expect(draft.value).toContain("Risk: medium");
    await user.click(
      within(session).getByRole("button", { name: "Copy comment draft" }),
    );
    await user.click(
      within(session).getByRole("button", { name: "Convert to issue draft" }),
    );
    await waitFor(() =>
      expect(within(session).getByTestId("tool-timeline")).toHaveTextContent(
        "Derived issue",
      ),
    );
    await user.click(
      within(session).getByRole("button", { name: "End review" }),
    );
    await waitFor(() =>
      expect(within(session).getByTestId("tool-timeline")).toHaveTextContent(
        "Review complete",
      ),
    );
    await user.click(within(session).getByRole("button", { name: "Merge PR" }));
    await waitFor(() =>
      expect(client.http.mergePullRequest).toHaveBeenCalledWith("proj-a", 51),
    );
    await waitFor(() =>
      expect(within(session).getByTestId("tool-timeline")).toHaveTextContent(
        "Merge complete",
      ),
    );

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const alpha = await screen.findByRole("region", { name: "Alpha issues" });
    const linkedCard = within(alpha)
      .getByText("Crash on launch")
      .closest("article");
    expect(linkedCard).not.toBeNull();
    expect(linkedCard).toHaveTextContent("Issue closed");
    expect(linkedCard).toHaveTextContent("Implemented");
    expect(linkedCard).toHaveTextContent("Produced PR #51");

    const derivedCard = within(alpha)
      .getByText("Cover empty input")
      .closest("article");
    expect(derivedCard).not.toBeNull();
    expect(derivedCard).toHaveTextContent("From PR #51");
    expect(derivedCard).toHaveTextContent("Issue draft");
    await user.click(
      within(derivedCard as HTMLElement).getByRole("button", {
        name: "Research",
      }),
    );
    await waitFor(() =>
      expect(client.http.researchIssue).toHaveBeenCalledWith("proj-a", 900001, {
        provider_id: "codex",
        model_id: "codex-max",
        reasoning_effort: "medium",
      }),
    );
    const viewResearch = await within(derivedCard as HTMLElement).findByRole(
      "button",
      { name: "View research" },
    );
    await user.click(viewResearch);
    const research = await screen.findByTestId("research-result");
    expect(research).toHaveTextContent("Feasible");
    expect(research).toHaveTextContent("Likely");
    expect(research).toHaveTextContent("Small change");
    expect(research).toHaveTextContent("Split parser first");
    expect(research).toHaveTextContent("small");

    await user.click(
      within(screen.getByTestId("research-screen")).getByRole("button", {
        name: "From PR #51",
      }),
    );
    expect(await screen.findByTestId("pre-review-screen")).toBeInTheDocument();
  });

  it("researches an issue and runs an implementation session with a linked PR", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_issue_sync: true }, ANALYSIS_PROVIDERS),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectIssues.mockResolvedValue({
      project_id: "proj-a",
      unavailable: false,
      issues: [
        {
          number: 7,
          title: "Crash on launch",
          labels: ["bug", "ui"],
          url: "https://github.com/acme/proj-a/issues/7",
        },
      ],
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const alpha = await screen.findByRole("region", { name: "Alpha issues" });
    const card = within(alpha).getByRole("article");

    await user.click(within(card).getByRole("button", { name: "Research" }));
    await waitFor(() =>
      expect(client.http.researchIssue).toHaveBeenCalledWith("proj-a", 7, {
        provider_id: "codex",
        model_id: "codex-max",
        reasoning_effort: "medium",
      }),
    );
    const viewButton = await within(card).findByRole("button", {
      name: "View research",
    });
    await user.click(viewButton);
    const detail = await screen.findByTestId("research-screen");
    const research = within(detail).getByTestId("research-result");
    expect(research).toHaveTextContent("Feasible");
    expect(research).toHaveTextContent("Likely");
    expect(research).toHaveTextContent("Small change");
    expect(research).toHaveTextContent("src/launch.ts");
    expect(research).toHaveTextContent("Guard the crash");
    expect(research).toHaveTextContent("Startup path");
    expect(research).toHaveTextContent("Split parser first");
    expect(research).toHaveTextContent("small");

    await user.click(
      within(detail).getByRole("button", { name: "Back to list" }),
    );
    const page = await screen.findByRole("region", { name: "Issues" });
    const cardAgain = within(page)
      .getByText("Crash on launch")
      .closest("article") as HTMLElement;
    await user.click(
      within(cardAgain).getByRole("button", {
        name: "Open implementation session",
      }),
    );
    const session = await screen.findByTestId("implementation-session-screen");
    expect(session).toHaveTextContent("fix/issue-7");
    expect(session).toHaveTextContent("Running");
    await user.type(within(session).getByLabelText("Link PR number"), "51");
    await user.click(within(session).getByRole("button", { name: "Link PR" }));
    expect(within(session).getByText("Produced PR #51")).toBeInTheDocument();
    await user.click(
      within(session).getByRole("button", { name: "Mark implementation done" }),
    );
    await waitFor(() => expect(session).toHaveTextContent("Done"));
    const timeline = within(session).getByTestId("tool-timeline");
    expect(timeline).toHaveTextContent("Implementation session");
    expect(timeline).toHaveTextContent("Produced PR");
    expect(dispatched(client, "thread_create").length).toBeGreaterThan(0);
  });

  it("banners and disables analysis actions without a runner or host method", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor({ supports_pr_sync: true, supports_issue_sync: true }, []),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockResolvedValue(
      pullRequests("proj-a", 1),
    );
    client.http.getProjectIssues.mockResolvedValue(issues("proj-a", 1));
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    expect(
      await within(page).findByTestId("analysis-unavailable-banner"),
    ).toHaveTextContent(
      "Pre-review and review analysis need an analysis runner.",
    );
    expect(
      within(
        await screen.findByRole("region", { name: "Alpha pull requests" }),
      ).getByRole("button", { name: "Pre-review" }),
    ).toBeDisabled();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const issuesPage = await screen.findByRole("region", { name: "Issues" });
    expect(
      await within(issuesPage).findByTestId("analysis-unavailable-banner"),
    ).toHaveTextContent("Issue research needs an analysis runner.");
    expect(
      within(
        await screen.findByRole("region", { name: "Alpha issues" }),
      ).getByRole("button", { name: "Research" }),
    ).toBeDisabled();
  });

  it("disables pre-review and research when the host lacks the analysis methods", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(
      HOST_ID,
      descriptor(
        { supports_pr_sync: true, supports_issue_sync: true },
        ANALYSIS_PROVIDERS,
      ),
    );
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.getProjectPullRequests.mockResolvedValue(
      pullRequests("proj-a", 1),
    );
    client.http.getProjectIssues.mockResolvedValue(issues("proj-a", 1));
    delete (client.http as Partial<typeof client.http>).prereviewPullRequest;
    delete (client.http as Partial<typeof client.http>).researchIssue;
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Pull requests" }),
    );
    const page = await screen.findByRole("region", { name: "Pull requests" });
    expect(
      await within(page).findByText("Pre-review is unavailable on this host."),
    ).toBeInTheDocument();
    expect(
      within(
        await screen.findByRole("region", { name: "Alpha pull requests" }),
      ).getByRole("button", { name: "Pre-review" }),
    ).toBeDisabled();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Issues" }),
    );
    const issuesPage = await screen.findByRole("region", { name: "Issues" });
    expect(
      await within(issuesPage).findByText(
        "Research is unavailable on this host.",
      ),
    ).toBeInTheDocument();
    expect(
      within(
        await screen.findByRole("region", { name: "Alpha issues" }),
      ).getByRole("button", { name: "Research" }),
    ).toBeDisabled();
  });
});

// Provider maintenance and desktop update chrome. These tests drive the public
// App boundary: the footer controls, the Settings dialog and the platform
// methods, never the maintenance service itself.

const PROVIDER_DIGEST =
  "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

function offer(providerId: string, displayName: string): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: "1.0.0",
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: [],
    },
    models: [],
  };
}

function behind(providerId = "codex"): ProviderUpdateCheck {
  return {
    provider_id: providerId,
    installed_version: "1.0.0",
    latest_version: "2.0.0",
    availability: "available",
    command: providerId === "codex" ? "codex update" : `${providerId} update`,
    command_digest: PROVIDER_DIGEST,
  };
}

function current(providerId: string): ProviderUpdateCheck {
  return {
    provider_id: providerId,
    installed_version: "2.0.0",
    latest_version: "2.0.0",
    availability: "up_to_date",
    command: null,
    command_digest: null,
  };
}

function unknown(providerId: string): ProviderUpdateCheck {
  return {
    provider_id: providerId,
    installed_version: null,
    latest_version: null,
    availability: "unknown",
    command: null,
    command_digest: null,
  };
}

function upset(providerId: string): ProviderUpdateCheck {
  return {
    provider_id: providerId,
    installed_version: null,
    latest_version: null,
    availability: "unsupported",
    command: null,
    command_digest: null,
  };
}

function job(status: UpdateJob["status"], outputTail = ""): UpdateJob {
  return {
    job_id: "job-1",
    provider_id: "codex",
    status,
    output_tail: outputTail,
    restart_advisory: null,
  };
}

type UpdateTransport = {
  check?: () => unknown | Promise<unknown>;
  start?: (params: Record<string, unknown>) => unknown | Promise<unknown>;
  status?: (params: Record<string, unknown>) => unknown | Promise<unknown>;
};

function programUpdates(client: FakeClient, transport: UpdateTransport) {
  type SubmitMock = {
    getMockImplementation: () => ((command: unknown) => unknown) | undefined;
    mockImplementation: (fn: (command: unknown) => unknown) => void;
  };
  const submit = client.submit as unknown as SubmitMock;
  const original = submit.getMockImplementation();
  submit.mockImplementation(async (command: unknown) => {
    const record = command as Record<string, unknown>;
    const method = String(record.method ?? "");
    if (method === "provider_update_check") {
      return transport.check ? await transport.check() : { providers: [] };
    }
    if (method === "provider_update_start") {
      return transport.start
        ? await transport.start(record)
        : { status: "rejected", reason: "unexpected" };
    }
    if (method === "provider_update_status") {
      return transport.status
        ? await transport.status(record)
        : job("succeeded");
    }
    return original?.(command);
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function providerRow(settings: HTMLElement, providerId: string): HTMLElement {
  const row = settings.querySelector<HTMLElement>(
    `[data-provider-id="${providerId}"]`,
  );
  if (!row) throw new Error(`missing provider row ${providerId}`);
  return row;
}

describe("provider update chrome", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
    platformHarness.getDesktopEnvironment.mockReset();
    platformHarness.getDesktopEnvironment.mockResolvedValue({
      os: "macos",
      arch: "arm64",
      appleSilicon: false,
    });
    platformHarness.checkAppUpdate.mockReset();
    platformHarness.checkAppUpdate.mockResolvedValue(null);
    platformHarness.downloadAndInstallAppUpdate.mockReset();
    platformHarness.downloadAndInstallAppUpdate.mockResolvedValue(undefined);
    platformHarness.relaunchApp.mockReset();
    platformHarness.relaunchApp.mockResolvedValue(undefined);
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("checks the active host on mount and lists behind providers in the update center", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [behind(), current("claude")] }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();

    expect(
      within(rootSidebar).queryByRole("button", { name: "Provider updates" }),
    ).toBeNull();
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    expect(trigger).toBeInTheDocument();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );

    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    expect(dialog.style.width).toBe("376px");
    const codexRow = providerRow(dialog, "codex");
    expect(codexRow).toHaveTextContent("v1.0.0 → v2.0.0");
    expect(codexRow).not.toHaveTextContent("Update available");
    expect(
      within(dialog).queryByText("Update available"),
    ).not.toBeInTheDocument();
    const updateCodex = within(codexRow).getByRole("button", {
      name: "Update Codex",
    });
    expect(updateCodex).toBeInTheDocument();
    expect(updateCodex).toHaveClass("bg-accent");
    const claudeRow = providerRow(dialog, "claude");
    expect(claudeRow).toHaveTextContent("v2.0.0");
    expect(claudeRow).not.toHaveTextContent("Up to date");
    expect(
      within(claudeRow).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    expect(
      within(dialog).getByRole("button", { name: "Check for updates" }),
    ).toBeInTheDocument();
  });

  it("shows only bare version numbers for agent tools", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [
        offer("codex", "Codex"),
        offer("opencode", "OpenCode"),
        offer("claude", "Claude Code"),
      ],
    });
    programUpdates(client, {
      check: () => ({
        providers: [
          {
            ...behind("codex"),
            installed_version: "codex-cli 0.179.0",
            latest_version: "v0.180.0",
          },
          {
            ...current("opencode"),
            installed_version: "opencode v2.6.7",
          },
          {
            ...current("claude"),
            installed_version: "2.1.356 (Claude Code)",
          },
        ],
      }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Updates" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Updates" });

    const codexRow = providerRow(dialog, "codex");
    expect(codexRow).toHaveTextContent("v0.179.0 → v0.180.0");
    expect(codexRow).not.toHaveTextContent("codex-cli");
    const opencodeRow = providerRow(dialog, "opencode");
    expect(opencodeRow).toHaveTextContent("v2.6.7");
    expect(opencodeRow).not.toHaveTextContent("opencode v2.6.7");
    const claudeRow = providerRow(dialog, "claude");
    expect(claudeRow).toHaveTextContent("v2.1.356");
    expect(claudeRow).not.toHaveTextContent("(Claude Code)");
  });

  it("waits for the active host connection before checking providers", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    let hostStatus: "connecting" | "connected" = "connecting";
    const listeners = new Set<() => void>();
    const manager = {
      hosts: () => [
        {
          hostId: HOST_ID,
          displayName: "Local",
          kind: "local_embedded",
          status: hostStatus,
          enabled: true,
        },
      ],
      totalPendingApprovals: () => 0,
      pendingApprovals: () => [],
      onUpdate: (listener: () => void) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    } as unknown as AppHostManager;
    programUpdates(client, {
      check: () => {
        if (hostStatus !== "connected") {
          throw new Error("rpc client is not connected");
        }
        return { providers: [current("codex")] };
      },
    });
    render(
      <AppProviders>
        <App client={client as unknown as AppClient} manager={manager} />
      </AppProviders>,
    );
    const rootSidebar = await sidebar();
    expect(dispatched(client, "provider_update_check")).toHaveLength(0);

    hostStatus = "connected";
    act(() => {
      for (const listener of listeners) listener();
    });
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Updates" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    expect(within(dialog).queryByRole("alert")).toBeNull();
    const codexRow = providerRow(dialog, "codex");
    expect(codexRow).toHaveTextContent("v2.0.0");
    expect(
      within(codexRow).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();
    expect(codexRow).not.toHaveTextContent("Up to date");
  });

  it("renders compact update cards with agent brand marks", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [
        offer("codex", "Codex"),
        offer("opencode", "OpenCode"),
        offer("claude", "Claude Code"),
      ],
    });
    programUpdates(client, {
      check: () => ({
        providers: [behind("codex"), current("opencode"), current("claude")],
      }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Updates" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Updates" });

    expect(dialog.style.width).toBe("376px");
    expect(dialog.className).toContain("rounded-card");
    expect(dialog.className).toContain("border-border-strong");
    expect(dialog.className).toContain("bg-surface-raised");
    expect(dialog.className).toContain("max-h-[480px]");
    expect(dialog.querySelector(".overflow-y-auto")).not.toBeNull();
    expect(
      within(dialog).queryByText("Official CLI install command"),
    ).toBeNull();

    const codexRow = providerRow(dialog, "codex");
    expect(codexRow.className).toContain("px-2");
    expect(codexRow.className).toContain("py-1.5");
    expect(codexRow.className).toContain("transition-colors");
    expect(codexRow.className).toContain("hover:bg-surface-muted");
    expect(codexRow).toHaveTextContent("v1.0.0 → v2.0.0");
    const rowLine = codexRow.firstElementChild as HTMLElement;
    expect(rowLine).toHaveClass("flex", "min-h-7", "items-center", "gap-2.5");
    const name = within(codexRow).getByText("Codex");
    expect(name).toHaveClass(
      "shrink-0",
      "whitespace-nowrap",
      "text-[13px]",
      "font-medium",
    );
    const versionLine = name.parentElement?.querySelector("span:last-child");
    expect(versionLine).toHaveClass(
      "flex",
      "min-w-0",
      "flex-1",
      "flex-wrap",
      "font-mono",
      "tabular-nums",
    );
    expect(within(dialog).queryByText("Update available")).toBeNull();
    expect(within(dialog).queryByText("Up to date")).toBeNull();
    const codexLogo = codexRow.querySelector("[data-agent-logo]");
    expect(codexLogo).not.toBeNull();
    expect(codexLogo).toHaveAttribute("data-agent-logo", "codex");
    expect(codexLogo).toHaveAttribute("aria-hidden", "true");
    expect(codexLogo).toHaveClass("size-5");
    expect(codexLogo?.parentElement).toHaveClass("size-6");

    const opencodeLogo = providerRow(dialog, "opencode").querySelector(
      "[data-agent-logo]",
    );
    expect(opencodeLogo).toHaveAttribute("data-agent-logo", "opencode");
    const claudeLogo = providerRow(dialog, "claude").querySelector(
      "[data-agent-logo]",
    );
    expect(claudeLogo).toHaveAttribute("data-agent-logo", "claude");
  });

  it("shows a compact failed agent update card with Retry", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [behind("codex")] }),
      start: () => ({ status: "accepted", job_id: "job-1" }),
      status: () => job("failed", "error: npm ERR! code EACCES"),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Updates" }),
    );
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    await user.click(
      within(providerRow(dialog, "codex")).getByRole("button", {
        name: "Update Codex",
      }),
    );
    await waitFor(() =>
      expect(
        within(providerRow(dialog, "codex")).getByRole("alert"),
      ).toHaveTextContent("error: npm ERR! code EACCES"),
    );
    const row = providerRow(dialog, "codex");
    expect(row).toHaveTextContent("v1.0.0 → v2.0.0");
    expect(row).not.toHaveTextContent("Failed");
    expect(within(row).getByRole("alert")).toHaveTextContent(
      "error: npm ERR! code EACCES",
    );
    expect(
      within(row).queryByRole("button", { name: "Update Codex" }),
    ).toBeNull();
    const retry = within(row).getByRole("button", { name: "Retry Codex" });
    expect(retry).toHaveClass("underline");
    expect(retry).toBeEnabled();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    await user.click(retry);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_start")).toHaveLength(2),
    );
  });

  it("re-checks provider updates on demand from Settings providers", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [current("codex")] }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });
    const checkButton = within(settings).getByRole("button", {
      name: "Check for provider updates",
    });
    await waitFor(() => expect(checkButton).toBeEnabled());
    await user.click(checkButton);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
  });

  it("keeps the update center idle when every provider is current, unknown or unsupported", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({
        providers: [current("codex"), unknown("claude"), upset("acp-custom")],
      }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "All updates up to date"),
    );
    expect(trigger.querySelector("span")).toBeNull();

    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    const codexRow = providerRow(dialog, "codex");
    expect(codexRow).toHaveTextContent("v2.0.0");
    expect(codexRow).not.toHaveTextContent("Up to date");
    expect(
      within(codexRow).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();
    const claudeRow = providerRow(dialog, "claude");
    expect(claudeRow).toHaveTextContent("Version unavailable");
    expect(claudeRow).not.toHaveTextContent("Unknown");
    expect(dialog.querySelector('[data-provider-id="acp-custom"]')).toBeNull();
    expect(
      within(dialog).queryByRole("button", { name: "Check all updates" }),
    ).toBeNull();
    expect(
      within(dialog).getByRole("button", { name: "Check for updates" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Update" })).toBeNull();
  });

  it("reports a failed check as unknown and keeps the header refresh usable", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    programUpdates(client, {
      check: () => {
        throw new Error("500 provider check failed");
      },
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "An update failed"),
    );

    await user.click(trigger);
    const updates = await screen.findByRole("dialog", { name: "Updates" });
    expect(within(updates).getByRole("alert")).toHaveTextContent(
      "500 provider check failed",
    );
    expect(
      within(updates).getByRole("button", { name: "Check for updates" }),
    ).toBeInTheDocument();
    await user.click(within(updates).getByRole("button", { name: "Retry" }));
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
    await user.click(
      within(updates).getByRole("button", { name: "Close updates" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Updates" })).toBeNull(),
    );

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });
    expect(providerRow(settings, "codex")).toHaveTextContent(/unknown/i);
  });

  it("opens Settings providers from the footer and starts only after confirmation", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    const succeeded = deferred<UpdateJob>();
    let statusCalls = 0;
    programUpdates(client, {
      check: () => ({ providers: [behind()] }),
      start: (params) => {
        expect(params.provider_id).toBe("codex");
        expect(params.command_digest).toBe(PROVIDER_DIGEST);
        return { status: "accepted", job_id: "job-1" };
      },
      status: () => {
        statusCalls += 1;
        return statusCalls === 1 ? job("running") : succeeded.promise;
      },
    });
    renderApp(client);
    const rootSidebar = await sidebar();

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });

    const row = providerRow(settings, "codex");
    expect(row).toHaveTextContent("1.0.0");
    expect(row).toHaveTextContent("2.0.0");
    expect(row).toHaveTextContent("codex update");
    expect(row).toHaveTextContent(PROVIDER_DIGEST);

    await user.click(within(row).getByRole("button", { name: "Update Codex" }));
    expect(dispatched(client, "provider_update_start")).toHaveLength(0);
    const confirm = await screen.findByRole("dialog", {
      name: "Confirm provider update",
    });
    expect(confirm).toHaveTextContent("codex update");
    expect(confirm).toHaveTextContent(PROVIDER_DIGEST);

    await user.click(
      within(confirm).getByRole("button", { name: "Confirm update" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_start")).toHaveLength(1),
    );
    expect(within(settings).queryByText(/succeeded/i)).toBeNull();

    succeeded.resolve(job("succeeded", "installed codex 2.0.0"));
    expect(
      await within(settings).findByRole("region", { name: "Update output" }),
    ).toHaveTextContent("installed codex 2.0.0");
    expect(await within(settings).findByText(/succeeded/i)).toBeInTheDocument();
  });

  it("changes nothing for busy, digest-mismatch, non-ready and failed jobs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    const starts: Array<
      | { status: "rejected"; reason: string }
      | { status: "accepted"; job_id: string }
    > = [
      { status: "rejected", reason: "busy" },
      { status: "rejected", reason: "digest_mismatch" },
      { status: "rejected", reason: "not_ready" },
      { status: "accepted", job_id: "job-1" },
    ];
    programUpdates(client, {
      check: () => ({ providers: [behind()] }),
      start: () => starts.shift(),
      status: () => job("failed", "error: npm ERR! code EACCES"),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });

    for (const pattern of [/busy/i, /digest/i, /not ready|not_ready/i]) {
      const row = providerRow(settings, "codex");
      await user.click(
        within(row).getByRole("button", { name: "Update Codex" }),
      );
      const confirm = await screen.findByRole("dialog", {
        name: "Confirm provider update",
      });
      await user.click(
        within(confirm).getByRole("button", { name: "Confirm update" }),
      );
      expect(await within(settings).findByText(pattern)).toBeInTheDocument();
      expect(within(settings).queryByText(/succeeded/i)).toBeNull();
    }

    await user.click(
      within(settings).getByRole("button", { name: "Update Codex" }),
    );
    await user.click(
      within(
        await screen.findByRole("dialog", {
          name: "Confirm provider update",
        }),
      ).getByRole("button", { name: "Confirm update" }),
    );
    expect(
      await within(settings).findByText("error: npm ERR! code EACCES"),
    ).toBeInTheDocument();
    expect(within(settings).queryByText(/succeeded/i)).toBeNull();
  });

  it("renders ACP and Claude SDK providers as unsupported without an Update action", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [
        offer("codex", "Codex"),
        offer("acp-custom", "My ACP Agent"),
        offer("claude_sdk", "Claude SDK"),
      ],
    });
    programUpdates(client, {
      check: () => ({
        providers: [upset("acp-custom"), upset("claude_sdk")],
      }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });

    for (const [providerId, name] of [
      ["acp-custom", "My ACP Agent"],
      ["claude_sdk", "Claude SDK"],
    ] as const) {
      const row = providerRow(settings, providerId);
      expect(row).toHaveTextContent(/unsupported/i);
      expect(
        within(row).queryByRole("button", {
          name: new RegExp(`update ${name}`, "i"),
        }),
      ).toBeNull();
    }
    expect(dispatched(client, "provider_update_start")).toHaveLength(0);
  });

  it("updates a single agent tool from the update center", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    const statusResult = deferred<UpdateJob>();
    programUpdates(client, {
      check: () => ({ providers: [behind("codex")] }),
      start: (params) => {
        expect(params.provider_id).toBe("codex");
        expect(params.command_digest).toBe(PROVIDER_DIGEST);
        return { status: "accepted", job_id: "job-1" };
      },
      status: () => statusResult.promise,
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    expect(within(dialog).queryByTestId("update-center-app")).toBeNull();

    await user.click(
      within(providerRow(dialog, "codex")).getByRole("button", {
        name: "Update Codex",
      }),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_start")).toHaveLength(1),
    );
    let row = providerRow(dialog, "codex");
    expect(row).toHaveTextContent("v1.0.0 → v2.0.0");
    expect(row).toHaveTextContent("Updating…");
    expect(row.querySelector('[data-status-ring="loading"]')).not.toBeNull();
    expect(
      within(row).queryByRole("button", { name: "Update Codex" }),
    ).toBeNull();
    expect(within(row).queryByRole("button", { name: "Updating…" })).toBeNull();

    statusResult.resolve({
      ...job("succeeded", "ok"),
      restart_advisory: "Restart Codex to use the new CLI.",
    });
    await waitFor(() =>
      expect(providerRow(dialog, "codex")).toHaveTextContent(
        "Restart Codex to use the new CLI.",
      ),
    );
    row = providerRow(dialog, "codex");
    expect(row).toHaveTextContent("v2.0.0");
    expect(row).not.toHaveTextContent("v1.0.0");
    expect(row).not.toHaveTextContent("Updated");
    expect(row).not.toHaveTextContent("Up to date");
    const check = within(row).getByRole("img", { name: "Up to date" });
    const actionGroup = check.parentElement as HTMLElement;
    expect(actionGroup).toHaveTextContent("Restart Codex to use the new CLI.");
    expect(actionGroup.firstElementChild).toHaveTextContent(
      "Restart Codex to use the new CLI.",
    );
    expect(actionGroup.lastElementChild).toBe(check);
    expect(
      within(row).queryByRole("button", { name: "Update Codex" }),
    ).toBeNull();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "All updates up to date"),
    );
  });

  it("updates the Braid app and all agent tools in parallel", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "desktop";
    platformHarness.checkAppUpdate.mockResolvedValue({
      currentVersion: "0.8.4",
      version: "0.9.0",
      date: null,
      releaseNotes: null,
    });
    const download = deferred<void>();
    platformHarness.downloadAndInstallAppUpdate.mockImplementation(
      async (onProgress) => {
        onProgress?.({ downloaded: 50, contentLength: 100 });
        await download.promise;
      },
    );
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    const jobs = new Map<string, ReturnType<typeof deferred<UpdateJob>>>();
    const statusCalls: string[] = [];
    let providerChecks = 0;
    programUpdates(client, {
      check: () => {
        providerChecks += 1;
        return providerChecks === 1
          ? { providers: [behind("codex"), behind("claude")] }
          : { providers: [current("codex"), current("claude")] };
      },
      start: (params) => {
        const providerId = String(params.provider_id);
        const jobId = `job-${providerId}`;
        jobs.set(jobId, deferred<UpdateJob>());
        return { status: "accepted", job_id: jobId };
      },
      status: (params) => {
        const jobId = String(params.job_id);
        statusCalls.push(jobId);
        return jobs.get(jobId)?.promise ?? Promise.resolve(job("succeeded"));
      },
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(platformHarness.checkAppUpdate).toHaveBeenCalledTimes(1),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "3 updates available"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    const appRow = within(dialog).getByTestId("update-center-app");
    expect(appRow.className).toContain("rounded-md");
    expect(appRow.className).toContain("border-border");
    expect(appRow.className).toContain("bg-surface");
    expect(appRow.className).toContain("p-2");
    expect(within(dialog).queryByText("Braid app")).toBeNull();
    expect(within(appRow).getByText("Braid desktop")).toBeInTheDocument();
    const appMark = appRow.querySelector("[data-brand-mark]");
    expect(appMark).not.toBeNull();
    expect(appMark).toHaveClass("size-5");
    expect(appMark?.parentElement).toHaveClass("size-6");
    expect(appRow).toHaveTextContent("v0.8.4 → v0.9.0");
    const appUpdateButton = within(appRow).getByRole("button", {
      name: "Update Braid desktop",
    });
    expect(appUpdateButton).toHaveTextContent("Update");
    expect(appUpdateButton).not.toHaveClass("bg-accent");
    expect(appUpdateButton.className).toContain("border-border");
    const codexUpdate = within(providerRow(dialog, "codex")).getByRole(
      "button",
      { name: "Update Codex" },
    );
    const claudeUpdate = within(providerRow(dialog, "claude")).getByRole(
      "button",
      { name: "Update Claude Code" },
    );
    expect(codexUpdate).not.toHaveClass("bg-accent");
    expect(claudeUpdate).not.toHaveClass("bg-accent");
    expect(codexUpdate.className).toContain("border-border");
    expect(claudeUpdate.className).toContain("border-border");
    const footerButton = () =>
      within(dialog).getByRole("button", { name: "Update all 3" });
    expect(footerButton()).toHaveTextContent("Update all");
    expect(footerButton()).toHaveTextContent("3");
    await user.click(footerButton());
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();

    await waitFor(() =>
      expect(platformHarness.downloadAndInstallAppUpdate).toHaveBeenCalledTimes(
        1,
      ),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_start")).toHaveLength(2),
    );
    expect(
      dispatched(client, "provider_update_start").map(
        (record) => record.provider_id,
      ),
    ).toEqual(["codex", "claude"]);
    await waitFor(() => expect(statusCalls).toContain("job-codex"));
    await waitFor(() => expect(statusCalls).toContain("job-claude"));
    expect(providerRow(dialog, "codex")).toHaveTextContent("Updating…");
    expect(providerRow(dialog, "claude")).toHaveTextContent("Updating…");

    jobs.get("job-codex")?.resolve({
      ...job("succeeded", "ok"),
      job_id: "job-codex",
      provider_id: "codex",
    });
    await waitFor(() =>
      expect(providerRow(dialog, "codex")).toHaveTextContent(
        "Takes effect in new sessions",
      ),
    );
    expect(providerRow(dialog, "claude")).toHaveTextContent("Updating…");
    const updatedCodex = providerRow(dialog, "codex");
    expect(updatedCodex).toHaveTextContent("v2.0.0");
    expect(
      within(updatedCodex).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();

    jobs.get("job-claude")?.resolve({
      ...job("succeeded", "ok"),
      job_id: "job-claude",
      provider_id: "claude",
    });
    await waitFor(() =>
      expect(providerRow(dialog, "claude")).toHaveTextContent(
        "Takes effect in new sessions",
      ),
    );
    const updatedClaude = providerRow(dialog, "claude");
    expect(updatedClaude).toHaveTextContent("v2.0.0");
    expect(
      within(updatedClaude).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();

    download.resolve();
    await waitFor(() =>
      expect(
        within(within(dialog).getByTestId("update-center-app")).getByRole(
          "button",
          { name: "Restart Braid" },
        ),
      ).toBeInTheDocument(),
    );
    const restartedAppRow = within(dialog).getByTestId("update-center-app");
    expect(restartedAppRow).toHaveTextContent("v0.8.4 → v0.9.0");
    expect(restartedAppRow).not.toHaveTextContent("Restart needed");
    expect(
      within(dialog).queryByText("Restart Braid to finish installing."),
    ).toBeNull();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    const headerRefresh = within(dialog).getByRole("button", {
      name: "Check for updates",
    });
    await waitFor(() => expect(headerRefresh).toBeEnabled());
    await user.click(headerRefresh);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
    await waitFor(() => expect(headerRefresh).toBeEnabled());
    const recheckedAppRow = within(dialog).getByTestId("update-center-app");
    expect(recheckedAppRow).toHaveTextContent("v0.8.4 → v0.9.0");
    expect(
      within(recheckedAppRow).getByRole("button", { name: "Restart Braid" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    expect(platformHarness.checkAppUpdate).toHaveBeenCalledTimes(1);
    await user.click(
      within(recheckedAppRow).getByRole("button", { name: "Restart Braid" }),
    );
    await waitFor(() =>
      expect(platformHarness.relaunchApp).toHaveBeenCalledTimes(1),
    );
  });

  it("re-checks provider updates from the update center header", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [current("codex")] }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "All updates up to date"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    expect(
      within(dialog).getAllByRole("button", { name: "Check for updates" }),
    ).toHaveLength(1);
    expect(
      within(dialog).queryByRole("button", { name: "Check all updates" }),
    ).toBeNull();
    const headerRefresh = within(dialog).getByRole("button", {
      name: "Check for updates",
    });
    expect(headerRefresh).toBeEnabled();
    await user.click(headerRefresh);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
  });

  it("disables per-row update actions while a provider check is in flight", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    let checkCount = 0;
    const pending = deferred<unknown>();
    programUpdates(client, {
      check: () => {
        checkCount += 1;
        return checkCount === 1
          ? { providers: [behind("codex")] }
          : pending.promise;
      },
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "1 update available"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    const updateButton = () =>
      within(providerRow(dialog, "codex")).getByRole("button", {
        name: "Update Codex",
      });
    expect(updateButton()).toBeEnabled();
    const headerRefresh = within(dialog).getByRole("button", {
      name: "Check for updates",
    });
    await user.click(headerRefresh);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
    await waitFor(() =>
      expect(
        within(providerRow(dialog, "codex")).queryByRole("button", {
          name: "Update Codex",
        }),
      ).toBeNull(),
    );
    const checkingRow = providerRow(dialog, "codex");
    expect(checkingRow.querySelector(".braid-skeleton")).not.toBeNull();
    expect(checkingRow).not.toHaveTextContent("v1.0.0 → v2.0.0");
    expect(headerRefresh).toBeDisabled();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
    pending.resolve({ providers: [behind("codex")] });
    await waitFor(() => expect(updateButton()).toBeEnabled());
    expect(
      providerRow(dialog, "codex").querySelector(".braid-skeleton"),
    ).toBeNull();
    expect(headerRefresh).toBeEnabled();
  });

  it("treats an available row without a confirmed command as unknown", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    programUpdates(client, {
      check: () => ({
        providers: [
          {
            provider_id: "codex",
            installed_version: "1.0.0",
            latest_version: "2.0.0",
            availability: "available",
            command: null,
            command_digest: null,
          },
        ],
      }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "All updates up to date"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    const row = providerRow(dialog, "codex");
    expect(row).toHaveTextContent("Unknown");
    expect(row).not.toHaveTextContent("Update available");
    expect(
      within(row).queryByRole("button", { name: "Update Codex" }),
    ).toBeNull();
    expect(
      within(dialog).queryByRole("button", { name: "Check all updates" }),
    ).toBeNull();
    expect(
      within(dialog).getByRole("button", { name: "Check for updates" }),
    ).toBeInTheDocument();
    expect(
      within(dialog).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
  });

  it("disables Settings provider checks while an update job runs and releases the busy state", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, {
      ...descriptor(),
      available_providers: [offer("codex", "Codex")],
    });
    const statusResult = deferred<UpdateJob>();
    programUpdates(client, {
      check: () => ({ providers: [behind("codex")] }),
      start: () => ({ status: "accepted", job_id: "job-1" }),
      status: () => statusResult.promise,
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });
    await user.click(
      within(providerRow(settings, "codex")).getByRole("button", {
        name: "Update Codex",
      }),
    );
    const confirm = await screen.findByRole("dialog", {
      name: "Confirm provider update",
    });
    await user.click(
      within(confirm).getByRole("button", { name: "Confirm update" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_start")).toHaveLength(1),
    );
    const checkButton = within(settings).getByRole("button", {
      name: "Check for provider updates",
    });
    await waitFor(() => expect(checkButton).toBeDisabled());
    expect(
      within(providerRow(settings, "codex")).getByRole("button", {
        name: "Update Codex",
      }),
    ).toBeDisabled();
    await waitFor(() => expect(trigger).toHaveAttribute("title", "Updating…"));
    await user.click(checkButton);
    expect(dispatched(client, "provider_update_check")).toHaveLength(1);

    statusResult.resolve(job("succeeded", "installed codex 2.0.0"));
    expect(
      await within(settings).findByRole("region", { name: "Update output" }),
    ).toHaveTextContent("installed codex 2.0.0");
    await waitFor(() => expect(checkButton).toBeEnabled());
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "1 update available"),
    );
  });

  it("clears a stale local result when provider checks change from Settings", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [behind("codex")] }),
      start: () => ({ status: "accepted", job_id: "job-1" }),
      status: () => job("succeeded", "ok"),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "1 update available"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    await user.click(
      within(providerRow(dialog, "codex")).getByRole("button", {
        name: "Update Codex",
      }),
    );
    await waitFor(() =>
      expect(providerRow(dialog, "codex")).toHaveTextContent(
        "Takes effect in new sessions",
      ),
    );
    const updated = providerRow(dialog, "codex");
    expect(updated).toHaveTextContent("v2.0.0");
    expect(
      within(updated).getByRole("img", { name: "Up to date" }),
    ).toBeInTheDocument();
    await user.click(
      within(dialog).getByRole("button", { name: "Close updates" }),
    );
    await user.click(
      within(rootSidebar).getByRole("button", { name: "Settings" }),
    );
    const settings = await screen.findByRole("dialog", { name: "Settings" });
    await user.click(
      within(settings).getByRole("button", { name: "Providers" }),
    );
    await within(settings).findByRole("heading", {
      level: 3,
      name: "Providers",
    });
    const checkButton = within(settings).getByRole("button", {
      name: "Check for provider updates",
    });
    await waitFor(() => expect(checkButton).toBeEnabled());
    await user.click(checkButton);
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
    await user.click(
      within(settings).getByRole("button", { name: "Close settings" }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Settings" })).toBeNull(),
    );
    await user.click(trigger);
    const reopened = await screen.findByRole("dialog", { name: "Updates" });
    const row = providerRow(reopened, "codex");
    await waitFor(() =>
      expect(
        within(row).getByRole("button", { name: "Update Codex" }),
      ).toBeInTheDocument(),
    );
    expect(row).toHaveTextContent("v1.0.0 → v2.0.0");
    expect(row).not.toHaveTextContent("Takes effect in new sessions");
    expect(row).not.toHaveTextContent("Update available");
    const updateButton = within(row).getByRole("button", {
      name: "Update Codex",
    });
    expect(updateButton).toHaveClass("bg-accent");
    expect(
      within(reopened).queryByRole("button", { name: /Update all/ }),
    ).toBeNull();
  });

  it("re-checks the Braid app from the update center header", async () => {
    const user = userEvent.setup();
    platformHarness.mode = "desktop";
    platformHarness.checkAppUpdate.mockResolvedValue(null);
    const client = createFakeClient();
    client.store.setHostDescriptor(HOST_ID, descriptor());
    programUpdates(client, {
      check: () => ({ providers: [current("codex")] }),
    });
    renderApp(client);
    const rootSidebar = await sidebar();
    await waitFor(() =>
      expect(platformHarness.checkAppUpdate).toHaveBeenCalledTimes(1),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(1),
    );
    const trigger = within(rootSidebar).getByRole("button", {
      name: "Updates",
    });
    await waitFor(() =>
      expect(trigger).toHaveAttribute("title", "All updates up to date"),
    );
    await user.click(trigger);
    const dialog = await screen.findByRole("dialog", { name: "Updates" });
    const appRow = within(dialog).getByTestId("update-center-app");
    expect(appRow).toHaveTextContent("Up to date");
    const appCheck = within(appRow).getByRole("img", { name: "Up to date" });
    expect(appRow.firstElementChild?.lastElementChild).toBe(appCheck);
    const headerRefresh = within(dialog).getByRole("button", {
      name: "Check for updates",
    });
    await waitFor(() => expect(headerRefresh).toBeEnabled());
    await user.click(headerRefresh);
    await waitFor(() =>
      expect(platformHarness.checkAppUpdate).toHaveBeenCalledTimes(2),
    );
    await waitFor(() =>
      expect(dispatched(client, "provider_update_check")).toHaveLength(2),
    );
  });
});

describe("WorkbenchPanel files wiring in the sidebar flow", () => {
  beforeEach(() => {
    localStorage.clear();
    platformHarness.mode = "web";
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ drawer: { open: true, tab: "files" } }),
    );
  });

  function withRestoredDrawer(client: ReturnType<typeof createFakeClient>) {
    localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ drawer: { open: true, tab: "files" } }),
    );
    client.store.setHostDescriptor(HOST_ID, descriptor());
    client.http.listProjects.mockResolvedValue([project("proj-a", "Alpha")]);
    client.http.listThreads.mockResolvedValue([thread()]);
    seedThread(client);
    client.http.listFs = vi.fn(async (path?: string) => {
      const current = path ?? "/worktrees/braid/auth";
      return {
        current_path: current,
        parent_path: path ? "/worktrees/braid/auth" : null,
        roots: ["/worktrees/braid/auth"],
        entries: [
          { name: "notes.md", path: `${current}/notes.md`, kind: "file" },
          { name: "other.txt", path: `${current}/other.txt`, kind: "file" },
        ],
      };
    });
  }

  it("restored drawer width and workspace search", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withRestoredDrawer(client);
    const searchWorkspaceFiles = vi.fn(async (_id: string, _q: string) => ({
      entries: [{ path: "src/deep/hidden.md", name: "hidden.md" }],
      truncated: false,
    }));
    const getWorkspaceFile = vi.fn(
      async () => new Blob(["sidebar deep preview"], { type: "text/plain" }),
    );
    Object.assign(client.http, { searchWorkspaceFiles, getWorkspaceFile });

    renderApp(client);
    const rootSidebar = await sidebar();
    await openThreadRow(user, rootSidebar, "Auth refactor");
    expect(
      screen.queryByRole("region", { name: "Workbench panel" }),
    ).toBeNull();
    await user.click(await screen.findByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(panel).toHaveAttribute("data-width", "expanded");
    await user.click(
      within(panel).getByRole("button", { name: "Restore panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "compact");
    await user.click(
      within(panel).getByRole("button", { name: "Expand panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "expanded");
    await within(panel).findByText("notes.md");

    await user.type(
      within(panel).getByRole("textbox", { name: "Search files" }),
      "hidden",
    );
    await waitFor(() =>
      expect(searchWorkspaceFiles).toHaveBeenCalledWith("ws-a", "hidden"),
    );
    expect(
      await within(panel).findByText("src/deep/hidden.md"),
    ).toBeInTheDocument();
    await user.click(
      within(panel).getByRole("button", { name: /hidden\.md/i }),
    );
    await waitFor(() =>
      expect(getWorkspaceFile).toHaveBeenCalledWith(
        "ws-a",
        "src/deep/hidden.md",
      ),
    );
    expect(
      within(panel).getByRole("tab", { name: "hidden.md" }),
    ).toHaveAttribute("aria-selected", "true");
    expect(
      await within(panel).findByText("sidebar deep preview"),
    ).toBeInTheDocument();
  });

  it("restores the expanded drawer width after visiting a host tool page", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withRestoredDrawer(client);

    renderApp(client);
    const rootSidebar = await sidebar();
    await openThreadRow(user, rootSidebar, "Auth refactor");
    await user.click(await screen.findByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(panel).toHaveAttribute("data-width", "expanded");
    await user.click(
      within(panel).getByRole("button", { name: "Restore panel" }),
    );
    expect(panel).toHaveAttribute("data-width", "compact");

    await user.click(
      within(rootSidebar).getByRole("button", { name: "Usage" }),
    );
    await screen.findByRole("region", { name: "Usage" });
    await user.click(screen.getByRole("button", { name: "Back" }));

    const remounted = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(remounted).not.toBe(panel);
    expect(remounted).toHaveAttribute("data-width", "expanded");
    expect(
      within(remounted).getByRole("button", { name: "Restore panel" }),
    ).toBeInTheDocument();
  });

  it("405 workspace search fallback", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    withRestoredDrawer(client);
    const searchWorkspaceFiles = vi.fn(async () => {
      throw Object.assign(new Error("method not allowed"), { status: 405 });
    });
    Object.assign(client.http, { searchWorkspaceFiles });

    renderApp(client);
    const rootSidebar = await sidebar();
    await openThreadRow(user, rootSidebar, "Auth refactor");
    await user.click(await screen.findByRole("button", { name: "Files" }));
    const panel = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    await within(panel).findByText("notes.md");
    await user.type(
      within(panel).getByRole("textbox", { name: "Search files" }),
      "notes",
    );
    expect(
      await within(panel).findByText(
        "Search unavailable; showing loaded files only.",
      ),
    ).toBeInTheDocument();
    expect(within(panel).queryByText("other.txt")).toBeNull();
    expect(within(panel).queryByRole("alert")).toBeNull();
    await user.click(
      within(panel).getByRole("button", { name: "Clear search" }),
    );
    expect(await within(panel).findByText("other.txt")).toBeInTheDocument();
  });
});
