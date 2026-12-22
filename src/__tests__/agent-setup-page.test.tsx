import type {
  AgentSessionCandidate,
  AgentSessionsHistoryAdoptResult,
  AgentSessionsHistoryScanResult,
  Project,
  ProviderHealthStatus,
  ProviderSummary,
} from "@braid/protocol-ts";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  AgentSetupPage,
  type AgentSetupPageProps,
  filterHistorySessions,
  groupHistorySessions,
  sessionAgentLabel,
  sortHistorySessions,
} from "../features/agent-setup";
import { makeHostDescriptor } from "./host-fixtures";
import type { FakeClient } from "./support/app-flow-harness";
import {
  asRecord,
  createFakeClient,
  dispatched,
  project,
  providerSummary,
  renderApp,
} from "./support/app-flow-harness";

const PREFERENCES_KEY = "braid.preferences";
const DAY_MS = 24 * 60 * 60 * 1000;

function providerRow(
  providerId: string,
  status: ProviderHealthStatus,
  detail: string | null = null,
  displayName?: string,
): ProviderSummary {
  const base = providerSummary(providerId);
  return {
    ...base,
    display_name:
      displayName ??
      (providerId === "claude"
        ? ""
        : providerId === "codex"
          ? "Codex"
          : providerId === "opencode"
            ? "OpenCode"
            : providerId === "antigravity"
              ? "Antigravity"
              : providerId),
    health: { status, detail },
  };
}

function descriptorFor(providers: ProviderSummary[]) {
  return makeHostDescriptor({
    host_id: "local-host",
    display_name: "Local Host",
    kind: "local_embedded",
    available_providers: providers,
  });
}

function historySession(
  overrides: Partial<AgentSessionCandidate> = {},
): AgentSessionCandidate {
  return {
    key: overrides.key ?? "claude:abc",
    source: overrides.source ?? "claude",
    session_id: overrides.session_id ?? "abc",
    title: overrides.title ?? "Auth refactor",
    cwd: overrides.cwd ?? "/work/braid",
    branch: overrides.branch ?? "feature/auth",
    model: overrides.model ?? "claude-sonnet",
    message_count: overrides.message_count ?? 4,
    subagent_count: overrides.subagent_count ?? 2,
    updated_at: overrides.updated_at ?? Date.now() - 60_000,
    file_path:
      overrides.file_path ?? "/home/dev/.claude/projects/braid/abc.jsonl",
    resume_command: overrides.resume_command ?? "claude --resume abc",
    preview_messages: overrides.preview_messages ?? [
      { role: "user", text: "Refactor auth" },
      { role: "assistant", text: "Done refactoring" },
    ],
    first_prompt: overrides.first_prompt ?? "Refactor the auth flow",
    resumable: overrides.resumable ?? true,
    project_id: overrides.project_id ?? null,
    thread_id: overrides.thread_id ?? null,
    already_imported: overrides.already_imported ?? false,
    new_turns: overrides.new_turns ?? 0,
  };
}

function adoptResult(
  overrides: {
    project?: Partial<Project>;
    thread_id?: string;
    created_thread?: boolean;
    added_turns?: number;
    total_turns?: number;
  } = {},
): AgentSessionsHistoryAdoptResult {
  return {
    project: {
      ...project(),
      project_id: overrides.project?.project_id ?? "proj-imported",
      name: overrides.project?.name ?? "Braid",
      root_path: overrides.project?.root_path ?? "/work/braid",
      ...overrides.project,
    },
    thread_id: overrides.thread_id ?? "thread-imported",
    created_thread: overrides.created_thread ?? true,
    added_turns: overrides.added_turns ?? 3,
    total_turns: overrides.total_turns ?? 3,
  };
}

function setupProps(
  overrides: Partial<AgentSetupPageProps> = {},
): AgentSetupPageProps {
  return {
    providers: [providerRow("codex", "ready")],
    onComplete: vi.fn(),
    onRefreshProviders: vi.fn(),
    onScanAgentSessions: vi.fn(async () => ({
      sessions: [],
      truncated: false,
    })),
    onAdoptAgentSession: vi.fn(async () => adoptResult()),
    onOpenImportedThread: vi.fn(),
    onOpenHistoryThread: vi.fn(),
    ...overrides,
  };
}

function installRpc(
  client: FakeClient,
  handlers: {
    providers: () => ProviderSummary[];
    scan?: () => AgentSessionsHistoryScanResult;
    adopt?: (key: string) => AgentSessionsHistoryAdoptResult;
  },
) {
  client.submit.mockImplementation(async (command: unknown) => {
    const record = asRecord(command);
    const method = String(record?.method ?? "");
    if (method === "provider_refresh") {
      return { providers: handlers.providers() };
    }
    if (method === "agent_sessions_history_scan") {
      if (!handlers.scan) {
        throw new Error("scan handler missing");
      }
      return handlers.scan();
    }
    if (method === "agent_sessions_history_adopt") {
      if (!handlers.adopt) {
        throw new Error("adopt handler missing");
      }
      return handlers.adopt(String(record?.key ?? ""));
    }
    return {
      command_id: "cmd-1",
      status: "accepted",
      data: null,
      error: null,
    };
  });
}

function markOnboarded() {
  window.localStorage.setItem(
    PREFERENCES_KEY,
    JSON.stringify({ agentSetup: { completedAt: 1234 } }),
  );
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("agent session history helpers", () => {
  const now = 1_800_000_000_000;
  const rows = [
    historySession({
      key: "claude:a",
      source: "claude",
      title: "Auth refactor",
      cwd: "/work/braid",
      preview_messages: [{ role: "user", text: "Extract token parser" }],
      updated_at: now - DAY_MS,
    }),
    historySession({
      key: "codex:b",
      source: "codex",
      title: "Docs pass",
      cwd: "/work/docs",
      branch: "docs",
      model: "gpt-5",
      preview_messages: [{ role: "user", text: "Rewrite README" }],
      updated_at: now - 2 * DAY_MS,
    }),
    historySession({
      key: "claude:c",
      source: "claude",
      title: "Empty session",
      cwd: "/work/braid",
      resumable: false,
      message_count: 0,
      preview_messages: [],
      updated_at: now,
    }),
  ];
  const allAgents = new Set(["claude", "codex"]);

  it("labels agents from their source id", () => {
    expect(sessionAgentLabel("claude")).toBe("Claude Code");
    expect(sessionAgentLabel("codex")).toBe("Codex");
  });

  it("filters by query text, selected agents and hide-empty", () => {
    expect(
      filterHistorySessions(rows, {
        query: "",
        agents: allAgents,
        hideEmpty: true,
      }).map((session) => session.key),
    ).toEqual(["claude:a", "codex:b"]);
    expect(
      filterHistorySessions(rows, {
        query: "",
        agents: allAgents,
        hideEmpty: false,
      }),
    ).toHaveLength(3);
    for (const query of ["token parser", "braid", "feature/auth"]) {
      expect(
        filterHistorySessions(rows, {
          query,
          agents: allAgents,
          hideEmpty: true,
        }).map((session) => session.key),
      ).toEqual(["claude:a"]);
    }
    expect(
      filterHistorySessions(rows, {
        query: "gpt-5",
        agents: allAgents,
        hideEmpty: true,
      }).map((session) => session.key),
    ).toEqual(["codex:b"]);
    expect(
      filterHistorySessions(rows, {
        query: "",
        agents: new Set(["codex"]),
        hideEmpty: true,
      }).map((session) => session.key),
    ).toEqual(["codex:b"]);
  });

  it("groups by project folder and by agent label", () => {
    const byProject = groupHistorySessions(rows, "project");
    expect(byProject.map((group) => group.label)).toEqual(["braid", "docs"]);
    expect(byProject[0]?.sessions.map((session) => session.key)).toEqual([
      "claude:a",
      "claude:c",
    ]);
    const byAgent = groupHistorySessions(rows, "agent");
    expect(byAgent.map((group) => group.label)).toEqual([
      "Claude Code",
      "Codex",
    ]);
    expect(byAgent[0]?.sessions).toHaveLength(2);
  });

  it("sorts newest updated first and falls back to oldest-first created order", () => {
    expect(
      sortHistorySessions(rows, "updated").map((session) => session.key),
    ).toEqual(["claude:c", "claude:a", "codex:b"]);
    expect(
      sortHistorySessions(rows, "created").map((session) => session.key),
    ).toEqual(["codex:b", "claude:a", "claude:c"]);
  });
});

describe("AgentSetupPage component", () => {
  it("advances from install to sign-in guidance when status becomes unauthenticated", async () => {
    const onRefreshProviders = vi.fn();
    const claudeInstalled = providerRow("claude", "not_installed");
    const claudeNeedsLogin = providerRow("claude", "unauthenticated", "1.2.3");
    const codexReady = providerRow("codex", "ready");
    const view = render(
      <AgentSetupPage
        providers={[claudeInstalled, codexReady]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    expect(screen.getByText("You're set.")).toBeInTheDocument();
    expect(screen.getByText("1 agent ready.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Set up" }));

    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(
      screen.getByText("npm install -g @anthropic-ai/claude-code"),
    ).toBeInTheDocument();
    expect(screen.getByText("Sign in to Claude Code")).toBeInTheDocument();
    const recheck = screen.getByRole("button", { name: "Re-check" });
    fireEvent.click(recheck);
    expect(onRefreshProviders).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Re-check" }),
      ).toBeInTheDocument(),
    );

    view.rerender(
      <AgentSetupPage
        providers={[claudeNeedsLogin, codexReady]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 2 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · 1.2.3")).toBeInTheDocument();
    expect(screen.getByText("claude auth login")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Re-check" }),
    ).toBeInTheDocument();
  });

  it("queues providers with Set up all and advances when one becomes ready", () => {
    const claudeMissing = providerRow("claude", "not_installed");
    const codexLogin = providerRow("codex", "unauthenticated", "2.0.0");
    const opencodeMissing = providerRow("opencode", "not_installed");
    const claudeReady = providerRow("claude", "ready");

    const view = render(
      <AgentSetupPage
        providers={[claudeMissing, codexLogin, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={vi.fn()}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Set up all" }));
    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · up next")).toBeInTheDocument();
    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(screen.getAllByRole("button", { name: "Queued" })).toHaveLength(2);

    view.rerender(
      <AgentSetupPage
        providers={[claudeReady, codexLogin, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={vi.fn()}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 2 of 2")).toBeInTheDocument();
    expect(screen.getByText("Installed · 2.0.0")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Queued" })).toBeInTheDocument();
  });
});

describe("first-run gate in the App", () => {
  it("shows onboarding for a fresh local host and hides it once completed", async () => {
    const client = createFakeClient();
    const providers = [providerRow("claude", "not_installed")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "Set up your agents." }),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Install, sign in, then start."),
    ).toBeInTheDocument();
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();
  });

  it("shows the workbench when the device already completed first-run setup", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("complementary", { name: "Projects" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument();
  });
});

describe("first-run guide completion", () => {
  it("selects a ready default, persists provider/model/completion and shows the summary", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "ready"),
      providerRow("codex", "ready"),
    ];
    client.store.setHostDescriptor(
      client.hostId,
      descriptorFor(
        providers.map((provider) => ({
          ...provider,
          health: { ...provider.health },
        })),
      ),
    );
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    expect(screen.getByText("2 agents ready.")).toBeInTheDocument();
    const codexRow = document.querySelector(
      '[data-provider-id="codex"]',
    ) as HTMLElement;
    await user.click(
      within(codexRow).getByRole("button", { name: "Set as default" }),
    );
    expect(codexRow).toHaveAttribute("data-default", "true");
    await user.click(screen.getByRole("button", { name: "Start with Codex" }));

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    const preferences = client.store.getState().preferences;
    expect(preferences.agentSetup?.completedAt).toEqual(expect.any(Number));
    expect(preferences.composerDefaults).toMatchObject({
      providerId: "codex",
      modelId: "codex-model-1",
      reasoningEffort: "medium",
    });
    expect(
      JSON.parse(window.localStorage.getItem(PREFERENCES_KEY) ?? "{}"),
    ).toMatchObject({
      agentSetup: { completedAt: preferences.agentSetup?.completedAt },
      composerDefaults: {
        providerId: "codex",
        modelId: "codex-model-1",
        reasoningEffort: "medium",
      },
    });
    expect(
      await screen.findByText(
        "Setup complete — Codex is ready and set as the default agent.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(
      screen.queryByText(
        "Setup complete — Codex is ready and set as the default agent.",
      ),
    ).not.toBeInTheDocument();
  });

  it("keeps the original completion timestamp when the guide is reopened later", async () => {
    const user = userEvent.setup();
    window.localStorage.setItem(
      PREFERENCES_KEY,
      JSON.stringify({ agentSetup: { completedAt: 555 } }),
    );
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: "Projects",
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    const dialog = await screen.findByRole("dialog");
    const nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));
    await user.click(
      await within(dialog).findByRole("button", {
        name: "Open first-run guide",
      }),
    );

    expect(await screen.findByTestId("agent-setup-page")).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Start with Codex" }));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(client.store.getState().preferences.agentSetup?.completedAt).toBe(
      555,
    );
  });

  it("confirms skipping with Stay on setup and Enter without an agent", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "not_installed"),
      providerRow("codex", "not_installed"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByText("Projects · after your first agent is ready"),
    ).toBeInTheDocument();
    expect(screen.queryByText("Agent session history")).not.toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Start without an agent" }),
    );
    let dialog = await screen.findByRole("dialog", {
      name: "Start without an agent?",
    });
    await user.click(
      within(dialog).getByRole("button", { name: "Stay on setup" }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("dialog", { name: "Start without an agent?" }),
      ).not.toBeInTheDocument(),
    );
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "Start without an agent" }),
    );
    dialog = await screen.findByRole("dialog", {
      name: "Start without an agent?",
    });
    await user.click(
      within(dialog).getByRole("button", { name: "Enter without an agent" }),
    );

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    const preferences = client.store.getState().preferences;
    expect(preferences.agentSetup?.completedAt).toEqual(expect.any(Number));
    expect(preferences.composerDefaults).toBeUndefined();
  });

  it("shows the Projects history section only after a provider is ready", async () => {
    const client = createFakeClient();
    const missing = providerRow("claude", "not_installed");
    const ready = providerRow("claude", "ready");
    let providers = [missing];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByRole("heading", { name: "Set up your agents." }),
    ).toBeInTheDocument();
    expect(screen.queryByText("Agent session history")).not.toBeInTheDocument();

    providers = [ready];
    act(() => {
      client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    });
    expect(
      await screen.findByRole("heading", { name: "Agent session history" }),
    ).toBeInTheDocument();
  });
});

describe("Agent session history panel", () => {
  it("renders the initial card, scans and lists session metadata and preview", async () => {
    const user = userEvent.setup();
    const onScanAgentSessions = vi.fn(async () => ({
      sessions: [
        historySession({
          key: "claude:abc",
          source: "claude",
          title: "Auth refactor",
          cwd: "/work/braid",
          branch: "feature/auth",
          model: "claude-sonnet",
          message_count: 6,
          subagent_count: 2,
          preview_messages: [
            { role: "user", text: "Refactor auth" },
            { role: "assistant", text: "Done refactoring" },
          ],
        }),
        historySession({
          key: "codex:def",
          source: "codex",
          session_id: "def",
          title: "Docs pass",
          cwd: "/work/docs",
          branch: "main",
          model: "gpt-5",
          message_count: 2,
          subagent_count: 0,
          preview_messages: [{ role: "user", text: "Rewrite README" }],
        }),
      ],
      truncated: true,
    }));
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions })} />);

    expect(
      screen.getByRole("heading", { name: "Agent session history" }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Find sessions" }));

    expect(await screen.findByText("Auth refactor")).toBeInTheDocument();
    expect(onScanAgentSessions).toHaveBeenCalledTimes(1);
    expect(screen.getByText("2 shown · 2 recent")).toBeInTheDocument();
    expect(screen.getByText("Done refactoring")).toBeInTheDocument();
    expect(screen.getByText("6 messages")).toBeInTheDocument();
    expect(screen.getByText("2 subagents")).toBeInTheDocument();
    expect(screen.getByText("claude-sonnet")).toBeInTheDocument();
    expect(
      screen.getByText("Showing the most recent sessions."),
    ).toBeInTheDocument();
    expect(screen.getAllByText("Not imported")).toHaveLength(2);
    const braidGroup = screen.getByRole("button", { name: /braid/ });
    expect(braidGroup).toHaveAttribute("aria-expanded", "true");

    await user.click(braidGroup);
    expect(braidGroup).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Auth refactor")).not.toBeInTheDocument();
    await user.click(braidGroup);
    expect(screen.getByText("Auth refactor")).toBeInTheDocument();
  });

  it("filters live by search text and supports opening the view on a scan", async () => {
    const user = userEvent.setup();
    const onScan = vi.fn(async () => ({
      sessions: [
        historySession({ key: "claude:a", title: "Auth refactor" }),
        historySession({
          key: "codex:b",
          source: "codex",
          session_id: "b",
          title: "Docs pass",
          cwd: "/work/docs",
          preview_messages: [{ role: "user", text: "Rewrite README" }],
        }),
      ],
      truncated: false,
    }));
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");

    const search = screen.getByRole("textbox", { name: "Search sessions" });
    await user.type(search, "readme");
    expect(screen.getByText("1 shown · 2 recent")).toBeInTheDocument();
    expect(screen.queryByText("Auth refactor")).not.toBeInTheDocument();
    expect(screen.getByText("Docs pass")).toBeInTheDocument();

    await user.clear(search);
    await user.type(search, "no-such-session");
    expect(
      screen.getByText("No sessions match your filters."),
    ).toBeInTheDocument();
  });

  it("filters agents from the view menu and restores them from the empty state", async () => {
    const user = userEvent.setup();
    const onScan = vi.fn(async () => ({
      sessions: [
        historySession({ key: "claude:a", title: "Auth refactor" }),
        historySession({
          key: "codex:b",
          source: "codex",
          session_id: "b",
          title: "Docs pass",
          cwd: "/work/docs",
          resumable: false,
          message_count: 0,
          preview_messages: [],
        }),
      ],
      truncated: false,
    }));
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");

    // Hide empty sessions defaults on, so the empty Codex row stays hidden.
    expect(screen.getByText("1 shown · 2 recent")).toBeInTheDocument();
    expect(screen.queryByText("Docs pass")).not.toBeInTheDocument();
    expect(screen.getByText("1 groups · 1 empty hidden")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "View" }));
    const viewGroup = screen.getByRole("group", { name: "View options" });
    await user.click(
      within(viewGroup).getByRole("checkbox", {
        name: "Hide empty sessions",
      }),
    );
    expect(screen.getByText("Docs pass")).toBeInTheDocument();
    expect(screen.getByText("2 shown · 2 recent")).toBeInTheDocument();

    await user.click(
      within(viewGroup).getByRole("checkbox", { name: "Codex" }),
    );
    expect(
      within(viewGroup).getByRole("checkbox", { name: "Codex" }),
    ).toHaveAttribute("aria-checked", "false");
    expect(screen.queryByText("Docs pass")).not.toBeInTheDocument();
    expect(screen.getByText("Auth refactor")).toBeInTheDocument();

    await user.click(within(viewGroup).getByRole("button", { name: "Clear" }));
    expect(screen.getByText("No agents selected")).toBeInTheDocument();
    expect(
      screen.queryByText("No sessions match your filters."),
    ).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "View" }));
    expect(
      screen.queryByRole("group", { name: "View options" }),
    ).not.toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Select all" }));
    expect(screen.getByText("Auth refactor")).toBeInTheDocument();
    expect(screen.getByText("Docs pass")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "No messages to resume" }),
    ).toBeDisabled();
  });

  it("regroups by agent and sorts by updated or created", async () => {
    const user = userEvent.setup();
    const now = Date.now();
    const onScan = vi.fn(async () => ({
      sessions: [
        historySession({
          key: "claude:old",
          title: "Older session",
          updated_at: now - 5 * DAY_MS,
        }),
        historySession({
          key: "codex:new",
          source: "codex",
          session_id: "new",
          title: "Newer session",
          cwd: "/work/docs",
          updated_at: now - DAY_MS,
        }),
      ],
      truncated: false,
    }));
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Older session");

    const titles = () =>
      screen
        .getAllByRole("button", { name: /Older session|Newer session/ })
        .map((button) => button.textContent ?? "");
    expect(titles()[0]).toContain("Newer session");

    await user.click(screen.getByRole("button", { name: "Created" }));
    expect(titles()[0]).toContain("Older session");

    await user.click(screen.getByRole("button", { name: "View" }));
    const viewGroup = screen.getByRole("group", { name: "View options" });
    await user.click(within(viewGroup).getByRole("button", { name: "Agent" }));
    expect(
      within(viewGroup).getByRole("button", { name: "Agent" }),
    ).toHaveAttribute("aria-pressed", "true");
    expect(
      screen.getAllByRole("button", { name: /Claude Code|Codex/ }).length,
    ).toBeGreaterThan(0);
  });

  it("shows an empty state with rescan and an error state with retry", async () => {
    const user = userEvent.setup();
    let scans = 0;
    const onScan = vi.fn(async () => {
      scans += 1;
      if (scans === 1) {
        return { sessions: [], truncated: false };
      }
      if (scans === 2) {
        throw new Error("boom");
      }
      return { sessions: [historySession()], truncated: false };
    });
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);

    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    expect(
      await screen.findByText("No session history found"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Scan again" }));
    expect(
      await screen.findByText("Could not read session history"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("Auth refactor")).toBeInTheDocument();
    expect(scans).toBe(3);
  });

  it("shows a scanning state while the scan is pending", async () => {
    const user = userEvent.setup();
    let resolveScan: (value: AgentSessionsHistoryScanResult) => void = () => {};
    const onScan = vi.fn(
      () =>
        new Promise<AgentSessionsHistoryScanResult>((resolve) => {
          resolveScan = resolve;
        }),
    );
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    expect(screen.getByText("Scanning sessions")).toBeInTheDocument();
    await act(async () => {
      resolveScan({ sessions: [historySession()], truncated: false });
      await Promise.resolve();
    });
    expect(await screen.findByText("Auth refactor")).toBeInTheDocument();
  });

  it("expands details with first prompt, recent turns, metadata and copy buttons", async () => {
    const user = userEvent.setup();
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const session = historySession({
      key: "claude:abc",
      session_id: "abc",
      title: "Auth refactor",
      cwd: "/work/braid",
      branch: "feature/auth",
      model: "claude-sonnet",
      message_count: 6,
      subagent_count: 2,
      file_path: "/home/dev/.claude/projects/braid/abc.jsonl",
      resume_command: "claude --resume abc",
      first_prompt: "Refactor the auth flow",
      preview_messages: [
        { role: "user", text: "Oldest preview" },
        { role: "user", text: "Second preview" },
        { role: "assistant", text: "Third preview" },
        { role: "assistant", text: "Latest preview" },
      ],
    });
    const onScan = vi.fn(async () => ({
      sessions: [session],
      truncated: false,
    }));
    render(<AgentSetupPage {...setupProps({ onScanAgentSessions: onScan })} />);
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");

    const row = document.querySelector(
      '[data-session-key="claude:abc"]',
    ) as HTMLElement;
    expect(row).toBeTruthy();
    const toggle = within(row).getByRole("button", { name: /Auth refactor/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");

    expect(within(row).getByText("Refactor the auth flow")).toBeInTheDocument();
    expect(within(row).queryByText("Oldest preview")).not.toBeInTheDocument();
    expect(within(row).getByText("Second preview")).toBeInTheDocument();
    expect(within(row).getByText("Third preview")).toBeInTheDocument();
    expect(within(row).getAllByText("Latest preview").length).toBeGreaterThan(
      0,
    );
    expect(
      within(row).getByText("Includes 2 subagent sessions."),
    ).toBeInTheDocument();
    expect(within(row).getByText("/work/braid")).toBeInTheDocument();
    expect(within(row).getByText("feature/auth")).toBeInTheDocument();
    expect(within(row).getAllByText("claude-sonnet").length).toBeGreaterThan(0);
    expect(
      within(row).getByText("/home/dev/.claude/projects/braid/abc.jsonl"),
    ).toBeInTheDocument();
    expect(within(row).getByText("claude --resume abc")).toBeInTheDocument();

    await user.click(
      within(row).getByRole("button", { name: "Copy resume command" }),
    );
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("claude --resume abc"),
    );
    expect(
      within(row).getByRole("button", { name: "Copy resume command" }),
    ).toHaveTextContent("Copied");
    await user.click(
      within(row).getByRole("button", { name: "Copy session ID" }),
    );
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("abc"));
    await user.click(
      within(row).getByRole("button", { name: "Copy log path" }),
    );
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith(
        "/home/dev/.claude/projects/braid/abc.jsonl",
      ),
    );
  });

  it("continues a fresh session by adopting its key and opening the imported thread", async () => {
    const user = userEvent.setup();
    const result = adoptResult();
    const onAdoptAgentSession = vi.fn(async () => result);
    const onOpenImportedThread = vi.fn();
    const onScan = vi.fn(async () => ({
      sessions: [historySession({ key: "claude:abc", title: "Auth refactor" })],
      truncated: false,
    }));
    render(
      <AgentSetupPage
        {...setupProps({
          onScanAgentSessions: onScan,
          onAdoptAgentSession,
          onOpenImportedThread,
          onOpenHistoryThread: vi.fn(),
        })}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Continue in Braid" }));

    await waitFor(() =>
      expect(onAdoptAgentSession).toHaveBeenCalledWith("claude:abc"),
    );
    await waitFor(() =>
      expect(onOpenImportedThread).toHaveBeenCalledWith(result),
    );
  });

  it("backfills an imported session, updates its row and opens it afterwards", async () => {
    const user = userEvent.setup();
    const onAdoptAgentSession = vi.fn(async () =>
      adoptResult({
        project: { project_id: "proj-existing" },
        thread_id: "thread-existing",
        created_thread: false,
        added_turns: 2,
        total_turns: 6,
      }),
    );
    const onOpenImportedThread = vi.fn();
    const onOpenHistoryThread = vi.fn();
    const onScan = vi.fn(async () => ({
      sessions: [
        historySession({
          key: "claude:abc",
          title: "Auth refactor",
          already_imported: true,
          new_turns: 2,
          thread_id: "thread-existing",
          project_id: "proj-existing",
        }),
      ],
      truncated: false,
    }));
    render(
      <AgentSetupPage
        {...setupProps({
          onScanAgentSessions: onScan,
          onAdoptAgentSession,
          onOpenImportedThread,
          onOpenHistoryThread,
        })}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Backfill +2" }));

    await waitFor(() =>
      expect(onAdoptAgentSession).toHaveBeenCalledWith("claude:abc"),
    );
    expect(onOpenImportedThread).not.toHaveBeenCalled();
    expect(
      await screen.findByText("Backfilled 2 messages, no duplicates"),
    ).toBeInTheDocument();
    const row = document.querySelector(
      '[data-session-key="claude:abc"]',
    ) as HTMLElement;
    expect(row).toBeTruthy();
    expect(
      within(row).getByText("Already in Braid · up to date"),
    ).toBeInTheDocument();
    expect(within(row).getByText("6 messages")).toBeInTheDocument();
    await user.click(within(row).getByRole("button", { name: "Open session" }));
    expect(onOpenHistoryThread).toHaveBeenCalledWith(
      "thread-existing",
      "proj-existing",
    );
  });

  it("opens an already imported session without calling adopt", async () => {
    const user = userEvent.setup();
    const onAdoptAgentSession = vi.fn();
    const onOpenHistoryThread = vi.fn();
    const onScan = vi.fn(async () => ({
      sessions: [
        historySession({
          key: "claude:abc",
          already_imported: true,
          new_turns: 0,
          thread_id: "thread-existing",
          project_id: "proj-existing",
        }),
      ],
      truncated: false,
    }));
    render(
      <AgentSetupPage
        {...setupProps({
          onScanAgentSessions: onScan,
          onAdoptAgentSession,
          onOpenHistoryThread,
        })}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");
    expect(
      screen.getByText("Already in Braid · up to date"),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Open session" }));
    expect(onOpenHistoryThread).toHaveBeenCalledWith(
      "thread-existing",
      "proj-existing",
    );
    expect(onAdoptAgentSession).not.toHaveBeenCalled();
  });

  it("shows an inline alert and resets the busy state when adopt fails", async () => {
    const user = userEvent.setup();
    const onAdoptAgentSession = vi.fn(async () => {
      throw new Error("disk is busy");
    });
    const onScan = vi.fn(async () => ({
      sessions: [historySession({ key: "claude:abc", title: "Auth refactor" })],
      truncated: false,
    }));
    render(
      <AgentSetupPage
        {...setupProps({
          onScanAgentSessions: onScan,
          onAdoptAgentSession,
        })}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Continue in Braid" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("disk is busy");
    expect(
      screen.getByRole("button", { name: "Continue in Braid" }),
    ).not.toBeDisabled();
  });

  it("completes setup from the Start button without importing history", async () => {
    const user = userEvent.setup();
    const onComplete = vi.fn();
    render(<AgentSetupPage {...setupProps({ onComplete })} />);
    await user.click(screen.getByRole("button", { name: "Start with Codex" }));
    expect(onComplete).toHaveBeenCalledWith({ providerId: "codex" });
  });
});

describe("agent session history in the App", () => {
  it("scans, adopts a fresh session, closes the guide and records completion", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    const imported = adoptResult({
      project: { project_id: "proj-imported", root_path: "/work/braid" },
    });
    client.http.listProjects.mockResolvedValue([imported.project]);
    installRpc(client, {
      providers: () => providers,
      scan: () => ({
        sessions: [
          historySession({ key: "claude:abc", title: "Auth refactor" }),
        ],
        truncated: false,
      }),
      adopt: () => imported,
    });

    renderApp(client);
    expect(
      await screen.findByRole("heading", { name: "You're set." }),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    expect(await screen.findByText("Auth refactor")).toBeInTheDocument();
    expect(dispatched(client, "agent_sessions_history_scan")).toHaveLength(1);
    await user.click(screen.getByRole("button", { name: "Continue in Braid" }));

    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );
    expect(dispatched(client, "agent_sessions_history_adopt")).toEqual([
      expect.objectContaining({
        method: "agent_sessions_history_adopt",
        key: "claude:abc",
      }),
    ]);
    const state = client.store.getState();
    expect(state.preferences.agentSetup?.completedAt).toEqual(
      expect.any(Number),
    );
    expect(
      state.hosts[client.hostId]?.projects.map((entry) => entry.project_id),
    ).toContain("proj-imported");
  });

  it("keeps the guide open with an inline error when adopt fails", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, {
      providers: () => providers,
      scan: () => ({
        sessions: [
          historySession({ key: "claude:abc", title: "Auth refactor" }),
        ],
        truncated: false,
      }),
      adopt: () => {
        throw new Error("disk is busy");
      },
    });

    renderApp(client);
    await screen.findByRole("heading", { name: "You're set." });
    await user.click(screen.getByRole("button", { name: "Find sessions" }));
    await screen.findByText("Auth refactor");
    await user.click(screen.getByRole("button", { name: "Continue in Braid" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("disk is busy");
    expect(screen.getByTestId("agent-setup-page")).toBeInTheDocument();
  });
});

describe("settings and workbench integration", () => {
  it("opens the first-run guide from Settings → Providers and from a provider row", async () => {
    const user = userEvent.setup();
    markOnboarded();
    const client = createFakeClient();
    const providers = [
      providerRow("claude", "ready"),
      providerRow("codex", "not_installed"),
      providerRow("opencode", "unauthenticated", "0.9.0"),
      providerRow("antigravity", "unknown"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: "Projects",
    });
    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    let dialog = await screen.findByRole("dialog");
    let nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));

    expect(
      await within(dialog).findByRole("heading", { name: "Agent setup" }),
    ).toBeInTheDocument();
    const setupSection = within(dialog).getByRole("region", {
      name: "Agent setup",
    });
    expect(within(setupSection).getByText("Ready")).toBeInTheDocument();
    const codexRow = setupSection.querySelector(
      '[data-setup-provider-id="codex"]',
    ) as HTMLElement;
    expect(
      within(codexRow).getByRole("button", { name: "Set up" }),
    ).toBeInTheDocument();
    const opencodeRow = setupSection.querySelector(
      '[data-setup-provider-id="opencode"]',
    ) as HTMLElement;
    expect(
      within(opencodeRow).getByRole("button", { name: "Sign in" }),
    ).toBeInTheDocument();
    const antigravityRow = setupSection.querySelector(
      '[data-setup-provider-id="antigravity"]',
    ) as HTMLElement;
    expect(within(antigravityRow).getByText("Checking…")).toBeInTheDocument();

    await user.click(
      within(setupSection).getByRole("button", {
        name: "Open first-run guide",
      }),
    );
    const page = await screen.findByTestId("agent-setup-page");
    expect(page).toBeInTheDocument();
    await user.click(within(page).getByRole("button", { name: "Back" }));
    await waitFor(() =>
      expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument(),
    );

    await user.click(within(sidebar).getByRole("button", { name: "Settings" }));
    dialog = await screen.findByRole("dialog");
    nav = within(dialog).getByRole("navigation", {
      name: "Settings categories",
    });
    await user.click(within(nav).getByRole("button", { name: "Providers" }));
    const reopenedSection = await within(dialog).findByRole("region", {
      name: "Agent setup",
    });
    const reopenedCodexRow = reopenedSection.querySelector(
      '[data-setup-provider-id="codex"]',
    ) as HTMLElement;
    await user.click(
      within(reopenedCodexRow).getByRole("button", { name: "Set up" }),
    );
    expect(await screen.findByTestId("agent-setup-page")).toBeInTheDocument();
    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Install Codex")).toBeInTheDocument();
  });

  it("shows the no-ready-agent workbench banner and opens agent settings", async () => {
    const user = userEvent.setup();
    markOnboarded();
    const client = createFakeClient();
    const providers = [
      providerRow("codex", "not_installed"),
      providerRow("claude", "unauthenticated"),
    ];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);

    expect(
      await screen.findByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Open settings" }));
    const dialog = await screen.findByRole("dialog");
    expect(
      await within(dialog).findByRole("heading", {
        name: "Providers",
        level: 2,
      }),
    ).toBeInTheDocument();
    expect(
      within(dialog).getByRole("region", { name: "Agent setup" }),
    ).toBeInTheDocument();
  });
});

describe("adversarial review repairs", () => {
  it("includes error providers in Set up all and advances after retry succeeds", async () => {
    const onRefreshProviders = vi.fn();
    const codexError = providerRow("codex", "error", "probe failed");
    const opencodeMissing = providerRow("opencode", "not_installed");
    const view = render(
      <AgentSetupPage
        providers={[codexError, opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: "Set up all" }));
    expect(screen.getByText("Could not check Codex")).toBeInTheDocument();
    expect(screen.getByText("probe failed")).toBeInTheDocument();
    expect(screen.getByText("Up next")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Queued" })).toBeDisabled();

    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(onRefreshProviders).toHaveBeenCalledTimes(1);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument(),
    );

    view.rerender(
      <AgentSetupPage
        providers={[providerRow("codex", "ready"), opencodeMissing]}
        onComplete={vi.fn()}
        onRefreshProviders={onRefreshProviders}
        onScanAgentSessions={vi.fn()}
        onAdoptAgentSession={vi.fn()}
      />,
    );

    expect(screen.getByText("Step 1 of 2")).toBeInTheDocument();
    expect(screen.getByText("Install OpenCode")).toBeInTheDocument();
  });

  it("hides the no-ready banner for unknown provider health", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "unknown")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    installRpc(client, { providers: () => providers });

    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      screen.queryByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).not.toBeInTheDocument();
  });

  it("hides the no-ready banner while the initial provider probe is pending", async () => {
    markOnboarded();
    const client = createFakeClient();
    const providers = [providerRow("codex", "not_installed")];
    client.store.setHostDescriptor(client.hostId, descriptorFor(providers));
    let resolveRefresh: (value: unknown) => void = () => {};
    client.submit.mockImplementation((command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "provider_refresh") {
        return new Promise((resolve) => {
          resolveRefresh = resolve;
        });
      }
      return Promise.resolve({
        command_id: "cmd-1",
        status: "accepted",
        data: null,
        error: null,
      });
    });

    renderApp(client);
    await waitFor(() =>
      expect(dispatched(client, "provider_refresh")).toHaveLength(1),
    );
    expect(
      screen.queryByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).not.toBeInTheDocument();

    await act(async () => {
      resolveRefresh({ providers });
      await Promise.resolve();
    });
    expect(
      await screen.findByText(
        "No agent is ready. Set one up in Settings → Providers.",
      ),
    ).toBeInTheDocument();
  });

  it("does not auto-open first-run onboarding for a remote host", async () => {
    const client = createFakeClient();
    const providers = [providerRow("codex", "ready")];
    client.store.setHostDescriptor(client.hostId, {
      ...descriptorFor(providers),
      kind: "remote_headless",
    });
    installRpc(client, { providers: () => providers });

    renderApp(client);
    expect(
      await screen.findByRole("complementary", { name: "Projects" }),
    ).toBeInTheDocument();
    expect(screen.queryByTestId("agent-setup-page")).not.toBeInTheDocument();
  });
});
