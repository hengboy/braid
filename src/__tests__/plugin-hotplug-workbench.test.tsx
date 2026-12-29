import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginSummary,
  PluginUiTreeNode,
  ThreadArtifact,
  UsageSummary,
} from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostSettingsDialog } from "../features/hosts/HostSettingsDialog";
import { AgentTeamWorkerPanel } from "../features/thread/AgentTeamWorkerPanel";
import { AgentTeamWorkerRow } from "../features/thread/AgentTeamWorkerRow";
import { UsagePanel } from "../features/tools/UsagePanel";
import { I18nProvider } from "../lib/i18n";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  dispatched,
  HOST_ID,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  providerSummary,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

function contributions(
  overrides: Partial<PluginSummary["contributes"]> = {},
): PluginSummary["contributes"] {
  return {
    panels: [],
    settings: [],
    settings_sections: [],
    composer_mentions: [],
    commands: [],
    mcp_servers: [],
    agents: [],
    skills: [],
    ...overrides,
  };
}

function pluginSummary(overrides: Partial<PluginSummary> = {}): PluginSummary {
  return {
    qualified_key: "braid.agent-team",
    id: "agent-team",
    publisher: "braid",
    name: "Agent Team",
    description: "Multi-agent Agent Team sessions.",
    version: "1.1.0",
    latest_version: null,
    previous_version: null,
    execution: "sidecar",
    status: "active",
    installed: true,
    enabled: true,
    official: true,
    categories: ["agent-team"],
    content_hash: "agent-team-hash",
    consent_fingerprint: "agent-team-fingerprint",
    access_growth: false,
    capabilities: [
      "thread:read",
      "thread:wakeup",
      "agent:spawn",
      "agent:orchestrate",
      "worktree:manage",
      "settings:own",
    ],
    contributes: contributions({
      panels: [
        {
          id: "agent-team-overview",
          title: "Agent Team overview",
          ui: "components",
          entry: "ui/panel.json",
        },
        {
          id: "agent-team-settings",
          title: "Agent Team settings",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings: [
        {
          key: "auto_feedback_to_lead",
          title: "Auto-feedback results to lead session",
          type: "boolean",
          enum: [],
          default: null,
          secret: false,
        },
      ],
      settings_sections: [
        {
          id: "agent-team",
          title: "Agent Team",
          description:
            "Manage Team Agents, model overrides and collaboration policies.",
          icon: "users",
          order: 10,
          parent_id: null,
          mode: "panel",
          panel_id: "agent-team-settings",
          setting_keys: [],
          scopes: ["global"],
          keywords: [],
        },
      ],
      composer_mentions: [
        "@scout",
        "@implementer",
        "@reviewer",
        "@orchestrator",
        "@feature-flow",
      ],
      commands: [
        {
          id: "agent-team.open_settings",
          title: "Agent Team settings...",
          description:
            "Manage Team Agents, model overrides and collaboration policies.",
          icon: "users",
          surfaces: ["palette", "thread_actions", "session_context"],
          action: {
            kind: "open_settings_section",
            section_id: "agent-team",
          },
        },
      ],
      agents: [
        {
          agent_id: "orchestrator",
          display_name: "Orchestrator",
          can_delegate: true,
          max_child_depth: 1,
        },
        {
          agent_id: "scout",
          display_name: "Scout",
          can_delegate: false,
          max_child_depth: 0,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.agent-team" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function workspaceNotesPlugin(
  overrides: Partial<PluginSummary> = {},
): PluginSummary {
  return pluginSummary({
    qualified_key: "braid.workspace-notes",
    id: "workspace-notes",
    name: "Workspace Notes",
    description: "Per-workspace notes panel.",
    version: "1.0.0",
    latest_version: "1.1.0",
    execution: "sandboxed-ui",
    content_hash: "notes-hash",
    capabilities: ["workspace:read", "settings:own"],
    categories: ["notes"],
    contributes: contributions({
      panels: [
        {
          id: "notes",
          title: "Workspace Notes",
          ui: "components",
          entry: "ui/panel.json",
        },
      ],
      settings: [
        {
          key: "note_style",
          title: "Note style",
          type: "string",
          enum: [],
          default: null,
          secret: false,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.workspace-notes" },
    ...overrides,
  });
}

function agentProfile(
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "read_only",
    prefer_heterogeneous: false,
    system_prompt: "Inspect the codebase.",
    updated_at: 1,
    can_delegate: false,
    max_child_depth: 0,
    ...overrides,
  };
}

function orchestrationAgents(): AgentTeamAgentProfile[] {
  return [
    agentProfile({
      agent_id: "scout",
      display_name: "Scout",
      system_prompt: "Scout.",
    }),
    agentProfile({
      agent_id: "orchestrator",
      display_name: "Orchestrator",
      system_prompt: "Coordinate delegated child agents.",
      can_delegate: true,
      max_child_depth: 1,
    }),
    agentProfile({
      agent_id: "implementer",
      display_name: "Implementer",
      permission_policy: "isolated_write",
      system_prompt: "Implement.",
    }),
    agentProfile({
      agent_id: "reviewer",
      display_name: "Reviewer",
      prefer_heterogeneous: true,
      system_prompt: "Review.",
    }),
  ];
}

function playbookFixtures(): AgentTeamPlaybookDefinition[] {
  return [
    {
      playbook_id: "feature-flow",
      display_name: "Feature Flow",
      description: "Scout, confirm plan, implement and review.",
      builtin: true,
      stages: [
        {
          stage_id: "scout",
          title: "Scout",
          gate: "automatic",
          agent_id: "scout",
          expected_verdict: null,
        },
        {
          stage_id: "plan",
          title: "Confirm Plan",
          gate: "human_confirm",
          agent_id: null,
          expected_verdict: null,
        },
        {
          stage_id: "implement",
          title: "Implement",
          gate: "automatic",
          agent_id: "implementer",
          expected_verdict: null,
        },
      ],
    },
    {
      playbook_id: "review-gate",
      display_name: "Review Gate",
      description: "Independent reviewer pass.",
      builtin: true,
      stages: [],
    },
  ];
}

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement cursor export",
    provider: "claude",
    provider_session_id: "session-1",
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/agent-team-impl",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement cursor export",
      read_scope: ["src/export"],
      write_scope: ["src/export/**"],
      anchor_refs: [],
      verify_commands: ["pnpm test"],
      expected_verdict: "done",
      upstream_worker_ids: [],
      parent_context_mode: "none",
      handoff_digest: null,
      artifact_refs: [],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "completed",
    verdict: "done",
    result_summary: "Implemented cursor export.",
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 1500,
      cost_usd: 0.02,
    },
    changed_files: [],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: true,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1000,
    started_at: 1000,
    finished_at: 2000,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: false,
    playbook_run_id: null,
    ...overrides,
  };
}

function scoutWorker(): AgentTeamWorkerSummary {
  return worker({
    worker_id: "worker-scout",
    short_id: "scout-1",
    agent_id: "scout",
    title: "Research export bottleneck",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    changed_files: [
      {
        path: "docs/scout-report-w1.md",
        additions: 64,
        deletions: 0,
        is_new: true,
      },
    ],
    result_summary: "Found the export bottleneck.",
  });
}

function workerTurn(
  overrides: Partial<AgentTeamWorkerTurn> = {},
): AgentTeamWorkerTurn {
  return {
    turn_id: "wt-1",
    worker_id: "worker-scout",
    ordinal: 1,
    status: "completed",
    user_message: {
      text: "Research export bottleneck",
      attachments: [],
    },
    items: [
      {
        item_id: "item-r1",
        ordinal: 1,
        kind: "reasoning",
        segment_id: "r1",
        text: "Read the export loop first.",
        created_at: 1100,
      },
      {
        item_id: "item-t1",
        ordinal: 2,
        kind: "tool_call",
        tool_call_id: "tool-write-1",
        text: "write",
        created_at: 1200,
      },
      {
        item_id: "item-a1",
        ordinal: 3,
        kind: "assistant_text",
        segment_id: "a1",
        text: "Wrote the scout report.",
        created_at: 1300,
      },
    ],
    tool_calls: [
      {
        tool_call_id: "tool-write-1",
        name: "write",
        status: "completed",
        output_preview: null,
        blob_sha256: null,
        category: "file_change",
        title: "Write scout report",
        started_at: 1200,
        finished_at: 1250,
        metadata: {
          files: [
            {
              path: "docs/scout-report-w1.md",
              additions: 64,
              deletions: 0,
              is_new: true,
            },
          ],
          todos: [],
        },
      },
    ],
    usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 1500,
      cost_usd: 0.02,
    },
    assistant_message: "Wrote the scout report.",
    reasoning_summary: "Read the export loop first.",
    error_code: null,
    error_message: null,
    auth_required: false,
    created_at: 1000,
    started_at: 1000,
    finished_at: 2000,
    first_token_at: 1100,
    ...overrides,
  };
}

function planArtifact(overrides: Partial<ThreadArtifact> = {}): ThreadArtifact {
  return {
    artifact_id: "artifact-plan",
    thread_id: "thread-1",
    path: ".ai-workflow/plans/feature/plan.md",
    title: "Feature plan",
    kind: "plan",
    source: "main_session",
    source_worker_id: null,
    pinned: true,
    created_at: 100,
    updated_at: 100,
    ...overrides,
  };
}

function usageSummary(withHistory: boolean): UsageSummary {
  const base: UsageSummary = {
    days: 30,
    totals: {
      input_tokens: 450,
      output_tokens: 150,
      total_tokens: 600,
      cost_usd: 0.3,
    },
    cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
    sources: [
      {
        source: "main_session",
        usage: {
          input_tokens: 450,
          output_tokens: 150,
          total_tokens: 600,
          cost_usd: 0.3,
        },
        cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
      },
    ],
    by_agent: [
      {
        key: "main_session",
        usage: {
          input_tokens: 450,
          output_tokens: 150,
          total_tokens: 600,
          cost_usd: 0.3,
        },
        cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
      },
    ],
    providers: [
      {
        key: "claude",
        usage: {
          input_tokens: 450,
          output_tokens: 150,
          total_tokens: 600,
          cost_usd: 0.3,
        },
        cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
      },
    ],
    models: [
      {
        key: "claude-model-1",
        usage: {
          input_tokens: 450,
          output_tokens: 150,
          total_tokens: 600,
          cost_usd: 0.3,
        },
        cost: { reported_usd: 0.3, reported_turns: 1, missing_turns: 0 },
      },
    ],
    projects: [],
    daily: [],
    weekly: [],
  };
  if (!withHistory) {
    return base;
  }
  return {
    ...base,
    totals: {
      input_tokens: 700,
      output_tokens: 300,
      total_tokens: 1000,
      cost_usd: null,
    },
    cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 1 },
    sources: [
      ...base.sources,
      {
        source: "agent_team",
        usage: {
          input_tokens: 250,
          output_tokens: 150,
          total_tokens: 400,
          cost_usd: 0.9,
        },
        cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 0 },
      },
    ],
    by_agent: [
      ...base.by_agent,
      {
        key: "implementer",
        usage: {
          input_tokens: 250,
          output_tokens: 150,
          total_tokens: 400,
          cost_usd: 0.9,
        },
        cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 0 },
      },
    ],
  };
}

function pluginDescriptor() {
  const base = hostDescriptor();
  return makeHostDescriptor({
    host_id: HOST_ID,
    available_providers: base.available_providers,
    capabilities: { supports_plugins: true },
  });
}

function installPluginHarness(initialPlugins?: PluginSummary[]) {
  const client = createFakeClient();
  let revision = 1;
  let plugins = initialPlugins ?? [pluginSummary(), workspaceNotesPlugin()];
  const listPlugins = vi.fn(
    async (): Promise<PluginListResponse> => ({
      revision,
      plugins: plugins.map((plugin) => ({ ...plugin })),
      catalog_sources: ["bundled"],
    }),
  );
  const disablePlugin = vi.fn(async (key: string) => {
    revision += 1;
    let updated = plugins.find((plugin) => plugin.qualified_key === key);
    plugins = plugins.map((plugin) => {
      if (plugin.qualified_key !== key) {
        return plugin;
      }
      updated = { ...plugin, enabled: false, status: "disabled" };
      return updated;
    });
    return {
      revision,
      plugin: updated ?? null,
      message: "Plugin disabled.",
    };
  });
  const enablePlugin = vi.fn(async (key: string) => {
    revision += 1;
    let updated = plugins.find((plugin) => plugin.qualified_key === key);
    plugins = plugins.map((plugin) => {
      if (plugin.qualified_key !== key) {
        return plugin;
      }
      updated = { ...plugin, enabled: true, status: "active" };
      return updated;
    });
    return {
      revision,
      plugin: updated ?? null,
      message: "Plugin enabled.",
    };
  });
  const renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request?: PluginPanelRenderRequest,
    ): Promise<{
      title: string;
      nodes: PluginUiTreeNode[];
      updated_at: number;
    }> =>
      _panelId === "agent-team-settings"
        ? {
            title: "Agent Team settings",
            nodes: [
              {
                kind: "text",
                text: "Agent Team settings panel",
                children: [],
              },
            ],
            updated_at: 1,
          }
        : {
            title: "Workspace Notes",
            nodes: [
              {
                kind: "card",
                label: "Notes",
                children: [
                  {
                    kind: "text",
                    text: "Rendered from plugin tree",
                    children: [],
                  },
                ],
              },
            ],
            updated_at: 1,
          },
  );
  const invokePluginPanelAction = vi.fn(async () => ({
    ok: true,
    message: "Notes updated.",
    nodes: null,
    close_dialog: false,
  }));
  const getPluginSettings = vi.fn(async (key: string) => ({
    qualified_key: key,
    values: { note_style: "plain" },
  }));
  const updatePluginSettings = vi.fn(
    async (key: string, request: { values: unknown }) => ({
      qualified_key: key,
      values: request.values,
    }),
  );
  const listAgentTeamAgents = vi.fn(async () => orchestrationAgents());
  const listAgentTeamPlaybooks = vi.fn(async () => playbookFixtures());
  const getUsage = vi.fn(async () => usageSummary(false));
  Object.assign(client.http, {
    listPlugins,
    disablePlugin,
    enablePlugin,
    renderPluginPanel,
    invokePluginPanelAction,
    getPluginSettings,
    updatePluginSettings,
    validatePlugin: vi.fn(),
    installPlugin: vi.fn(),
    updatePlugin: vi.fn(),
    rollbackPlugin: vi.fn(),
    uninstallPlugin: vi.fn(),
    listAgentTeamAgents,
    listAgentTeamPlaybooks,
    getUsage,
  });
  const agentTeamWorkerTurns = vi.fn(
    async (params: { thread_id: string; worker_id: string }) => {
      const host = client.store.getState().hosts[HOST_ID];
      return {
        worker_id: params.worker_id,
        turns: host?.workerTurns?.[params.worker_id] ?? [],
        hot: host?.workerHotSnapshots?.[params.worker_id] ?? null,
      };
    },
  );
  Object.assign(client, { agentTeamWorkerTurns });
  return {
    client,
    listPlugins,
    disablePlugin,
    enablePlugin,
    renderPluginPanel,
    getPluginSettings,
    updatePluginSettings,
    listAgentTeamAgents,
    listAgentTeamPlaybooks,
    getUsage,
    agentTeamWorkerTurns,
  };
}

async function toggleAgentTeam(
  user: ReturnType<typeof userEvent.setup>,
  sidebar: HTMLElement,
  enabled: boolean,
): Promise<void> {
  await user.click(within(sidebar).getByRole("button", { name: "Plugins" }));
  const marketplace = await screen.findByRole("region", {
    name: "Plugin marketplace",
  });
  await user.click(within(marketplace).getByRole("tab", { name: "Installed" }));
  const toggle = await within(marketplace).findByRole("switch", {
    name: "Toggle Agent Team",
  });
  expect(toggle).toHaveAttribute("aria-checked", String(enabled));
  await user.click(toggle);
  await waitFor(() =>
    expect(toggle).toHaveAttribute("aria-checked", String(!enabled)),
  );
  await user.click(
    within(marketplace).getByRole("button", { name: "Back to workspace" }),
  );
  await waitFor(() =>
    expect(
      screen.queryByRole("region", { name: "Plugin marketplace" }),
    ).toBeNull(),
  );
}

async function openUsage(
  user: ReturnType<typeof userEvent.setup>,
  sidebar: HTMLElement,
): Promise<HTMLElement> {
  await user.click(within(sidebar).getByRole("button", { name: "Usage" }));
  const usage = await screen.findByRole("region", { name: "Usage" });
  await within(usage).findByText("Total tokens");
  return usage;
}

async function closeUsage(
  user: ReturnType<typeof userEvent.setup>,
  usage: HTMLElement,
): Promise<void> {
  await user.click(within(usage).getByRole("button", { name: "Back" }));
  await screen.findByRole("region", { name: "Thread workspace" });
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("plugin hot-plug workbench wiring", () => {
  it("hot-disables and hot-enables Agent Team surfaces without reloading", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    harness.getUsage.mockResolvedValue(usageSummary(true));
    const scout = scoutWorker();
    const implementer = worker();
    seedThread(
      client,
      { title: "Auth refactor" },
      {
        agentTeamWorkers: [scout, implementer],
        threadArtifacts: [planArtifact()],
      },
    );
    client.store.applyAgentTeamWorkerTurns(HOST_ID, {
      worker_id: scout.worker_id,
      turns: [workerTurn()],
      hot: null,
    });

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
    );
    expect(within(sidebar).getByTestId("plugins-update-dot")).toBeVisible();
    const newThreadButton = within(sidebar).getByRole("button", {
      name: "New Thread",
    });
    const pluginsButton = within(sidebar).getByRole("button", {
      name: "Plugins",
    });
    expect(
      newThreadButton.compareDocumentPosition(pluginsButton) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    await openThread("Auth refactor");
    const contextPanel = screen.getByTestId("session-context-panel");
    await user.hover(
      within(contextPanel).getByTestId("session-context-plugins"),
    );
    expect(
      within(
        await screen.findByTestId("session-context-plugins-popover"),
      ).getByRole("button", { name: "Agent Team settings..." }),
    ).toBeInTheDocument();

    const workspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspace).getByRole("button", { name: "Thread actions" }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");

    // Enabled: Composer shows Team Agents, Playbooks and Agent Workers.
    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@");
    const mentionList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(mentionList).findByRole("group", { name: "Team Agents" });
    expect(
      within(mentionList).getByRole("group", { name: "Team Agents" }),
    ).toBeVisible();
    expect(
      within(mentionList).getByRole("group", { name: "Playbooks" }),
    ).toBeVisible();
    expect(
      within(mentionList).getByRole("group", { name: "Agent Workers" }),
    ).toBeVisible();
    expect(
      within(mentionList).getByRole("option", { name: /^@scout —/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).getByRole("option", { name: /^@implementer —/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).getByRole("option", { name: /^@feature-flow/ }),
    ).toBeInTheDocument();
    expect(
      within(mentionList).getByRole("option", { name: /^@worker:impl-2/ }),
    ).toBeInTheDocument();
    expect(within(mentionList).queryByText(/@role:/)).toBeNull();
    await user.keyboard("{Escape}");
    await user.clear(composer);

    // Enabled: Task Packet drawer opens with pinned handoff artifacts.
    await user.click(composer);
    await user.keyboard("@implementer ship cursor export");
    const capsule = await screen.findByTestId("task-packet-capsule");
    expect(capsule).toHaveTextContent("Dispatch to @implementer");
    await user.click(capsule);
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    expect(
      within(drawer).getByRole("checkbox", { name: "Artifact: Feature plan" }),
    ).toBeChecked();
    expect(
      within(drawer).getByRole("checkbox", {
        name: "Main Session recent summary",
      }),
    ).toBeChecked();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByTestId("task-packet-drawer")).toBeNull(),
    );
    await user.clear(composer);

    // Enabled: one-click relay from the worker row prefills the Composer.
    const scoutRow = await screen.findByTestId(
      "agent-team-worker-worker-scout",
    );
    const relay = within(scoutRow).getByRole("button", {
      name: "Dispatch @implementer",
    });
    expect(relay).toBeEnabled();
    await user.click(relay);
    const relayedComposer = await screen.findByLabelText("Message");
    await waitFor(() =>
      expect(relayedComposer.textContent).toContain("Based on @worker:scout-1"),
    );
    expect(await screen.findByTestId("task-packet-capsule")).toHaveTextContent(
      "Dispatch to @implementer",
    );
    await user.clear(relayedComposer);

    // Enabled: historical Worker detail shows the structured conversation and
    // an active Follow-up input.
    await user.click(
      within(scoutRow).getByTestId("agent-team-worker-open-worker-scout"),
    );
    const workerPanel = await screen.findByTestId("agent-team-worker-panel");
    expect(workerPanel).toHaveTextContent("@scout");
    expect(
      await within(workerPanel).findByText("Wrote the scout report."),
    ).toBeVisible();
    expect(
      within(workerPanel).getByLabelText("Follow up with Agent Worker"),
    ).toBeEnabled();

    // Hot-disable keeps the historical worker tab open read-only.
    await toggleAgentTeam(user, sidebar, true);
    expect(harness.disablePlugin).toHaveBeenCalledWith("braid.agent-team");
    await waitFor(() =>
      expect(harness.listPlugins.mock.calls.length).toBeGreaterThan(1),
    );

    const workspaceAfterDisable = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(workspaceAfterDisable).getByRole("button", {
        name: "Thread actions",
      }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Rename" }),
    ).toBeInTheDocument();
    expect(
      screen.queryByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeNull();
    await user.keyboard("{Escape}");

    const readonlyWorkerPanel = screen.getByTestId("agent-team-worker-panel");
    expect(readonlyWorkerPanel).toBeVisible();
    expect(screen.getByTestId("worker-readonly-notice")).toHaveTextContent(
      "read-only",
    );
    expect(screen.queryByLabelText("Follow up with Agent Worker")).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Send summary to lead" }),
    ).toBeNull();
    expect(
      screen.getByTestId("session-context-agent-workers-readonly"),
    ).toBeVisible();

    const disabledScoutRow = screen.getByTestId(
      "agent-team-worker-worker-scout",
    );
    expect(
      within(disabledScoutRow).getByRole("button", {
        name: "Dispatch @implementer",
      }),
    ).toBeDisabled();
    expect(
      within(disabledScoutRow).getByRole("button", { name: "Pin" }),
    ).toBeDisabled();

    // Disabled: Composer hides Agent Team groups, keeps generic Artifacts,
    // hides the Task Packet drawer and stops intercepting @<agent>.
    const disabledComposer = await screen.findByLabelText("Message");
    await user.click(disabledComposer);
    await user.keyboard("@");
    const disabledList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    expect(
      within(disabledList).queryByRole("group", { name: "Team Agents" }),
    ).toBeNull();
    expect(
      within(disabledList).queryByRole("group", { name: "Playbooks" }),
    ).toBeNull();
    expect(
      within(disabledList).queryByRole("group", { name: "Agent Workers" }),
    ).toBeNull();
    expect(
      within(disabledList).getByRole("group", { name: "Artifacts & Files" }),
    ).toBeVisible();
    await user.keyboard("{Escape}");
    await user.clear(disabledComposer);

    await user.click(disabledComposer);
    await user.keyboard("@implementer ship it");
    await user.keyboard("{Escape}");
    expect(screen.queryByTestId("composer-task-packet")).toBeNull();
    const submitsBefore = dispatched(client, "message_submit").length;
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "message_submit").length).toBeGreaterThan(
        submitsBefore,
      ),
    );
    expect(dispatched(client, "agent_team_worker_spawn")).toHaveLength(0);
    expect(dispatched(client, "message_submit").at(-1)).toMatchObject({
      method: "message_submit",
      message: { text: "@implementer ship it" },
    });

    // Disabled: generic Artifacts stay readable and Pin remains writable.
    const disabledContext = screen.getByTestId("session-context-panel");
    const artifactsSection = within(disabledContext).getByTestId(
      "session-context-artifacts",
    );
    expect(artifactsSection).toBeVisible();
    const artifactsToggle = within(artifactsSection).getByTestId(
      "session-context-artifacts-toggle",
    );
    if (artifactsToggle.getAttribute("aria-expanded") !== "true") {
      await user.click(artifactsToggle);
    }
    const planPin = artifactsSection.querySelector(
      '[data-session-context-artifact-pin=".ai-workflow/plans/feature/plan.md"]',
    ) as HTMLElement | null;
    expect(planPin).not.toBeNull();
    expect(planPin).toBeEnabled();
    expect(planPin).toHaveTextContent("Pinned");
    await user.click(planPin as HTMLElement);
    await waitFor(() =>
      expect(dispatched(client, "thread_artifact_set_pinned")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_artifact_set_pinned")[0]).toMatchObject({
      method: "thread_artifact_set_pinned",
      thread_id: "thread-1",
      artifact_id: "artifact-plan",
      pinned: false,
    });

    // Disabled: UsagePanel keeps BY AGENT because historical worker data exists.
    const disabledUsage = await openUsage(user, sidebar);
    expect(
      within(disabledUsage).getByRole("heading", { name: "By Agent" }),
    ).toBeVisible();
    expect(
      within(disabledUsage).getByRole("list", { name: "By Agent" }),
    ).toHaveTextContent("@implementer");
    await closeUsage(user, disabledUsage);

    // Hot-enable restores every Agent Team surface immediately.
    await toggleAgentTeam(user, sidebar, false);
    expect(harness.enablePlugin).toHaveBeenCalledWith("braid.agent-team");

    await waitFor(() =>
      expect(screen.queryByTestId("worker-readonly-notice")).toBeNull(),
    );
    expect(screen.getByLabelText("Follow up with Agent Worker")).toBeEnabled();
    const restoredScoutRow = await screen.findByTestId(
      "agent-team-worker-worker-scout",
    );
    expect(
      within(restoredScoutRow).getByRole("button", {
        name: "Dispatch @implementer",
      }),
    ).toBeEnabled();

    const restoredComposer = await screen.findByLabelText("Message");
    await user.click(restoredComposer);
    await user.keyboard("@");
    const restoredList = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(restoredList).findByRole("group", { name: "Team Agents" });
    expect(
      within(restoredList).getByRole("group", { name: "Playbooks" }),
    ).toBeVisible();
    expect(
      within(restoredList).getByRole("group", { name: "Agent Workers" }),
    ).toBeVisible();
    await user.keyboard("{Escape}");
    await user.clear(restoredComposer);

    await user.click(restoredComposer);
    await user.keyboard("@implementer ship it");
    expect(await screen.findByTestId("task-packet-capsule")).toBeVisible();

    const restoredWorkspace = await screen.findByRole("region", {
      name: "Thread workspace",
    });
    await user.click(
      within(restoredWorkspace).getByRole("button", {
        name: "Thread actions",
      }),
    );
    expect(
      await screen.findByRole("menuitem", { name: "Agent Team settings..." }),
    ).toBeInTheDocument();
    await user.keyboard("{Escape}");
  });

  it("shows Usage BY AGENT only when the plugin is enabled or history exists", async () => {
    const renderUsage = (
      summary: UsageSummary,
      agentTeamPluginEnabled: boolean,
    ) => {
      const queryClient = new QueryClient({
        defaultOptions: { queries: { retry: false, staleTime: 0 } },
      });
      return render(
        <QueryClientProvider client={queryClient}>
          <I18nProvider language="en">
            <UsagePanel
              hostId={HOST_ID}
              projects={[]}
              http={{ getUsage: vi.fn(async () => summary) }}
              localOnly={false}
              agentTeamPluginEnabled={agentTeamPluginEnabled}
              onBack={vi.fn()}
            />
          </I18nProvider>
        </QueryClientProvider>,
      );
    };

    const enabledView = renderUsage(usageSummary(false), true);
    const enabledUsage = screen.getByRole("region", { name: "Usage" });
    await within(enabledUsage).findByText("Total tokens");
    expect(
      within(enabledUsage).getByRole("heading", { name: "By Agent" }),
    ).toBeVisible();
    expect(
      within(enabledUsage).getByRole("tablist", { name: "Usage source" }),
    ).toBeInTheDocument();
    enabledView.unmount();

    const disabledView = renderUsage(usageSummary(false), false);
    const disabledUsage = screen.getByRole("region", { name: "Usage" });
    await within(disabledUsage).findByText("Total tokens");
    expect(
      within(disabledUsage).queryByRole("heading", { name: "By Agent" }),
    ).toBeNull();
    expect(
      within(disabledUsage).queryByRole("tablist", { name: "Usage source" }),
    ).toBeNull();
    expect(
      within(disabledUsage).getByRole("heading", { name: "Providers" }),
    ).toBeVisible();
    disabledView.unmount();

    renderUsage(usageSummary(true), false);
    const historyUsage = screen.getByRole("region", { name: "Usage" });
    await within(historyUsage).findByText("Total tokens");
    expect(
      within(historyUsage).getByRole("heading", { name: "By Agent" }),
    ).toBeVisible();
    expect(
      within(historyUsage).getByRole("list", { name: "By Agent" }),
    ).toHaveTextContent("@implementer");
  });

  it("forwards pluginRevision bumps to an embedded settings plugin panel", async () => {
    let renderCount = 0;
    const renderPluginPanel = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request?: PluginPanelRenderRequest,
      ) => {
        renderCount += 1;
        return {
          title: "Agent Team settings",
          nodes: [
            {
              kind: "text",
              text: `Agent Team settings panel ${renderCount}`,
              children: [],
            },
          ],
          updated_at: renderCount,
        };
      },
    );
    const invokePluginPanelAction = vi.fn(
      async (
        _key: string,
        _panelId: string,
        _request: PluginPanelActionRequest,
      ): Promise<PluginPanelActionResponse> => ({
        ok: true,
        message: null,
        nodes: null,
        close_dialog: false,
      }),
    );
    const pluginPanelClient = { renderPluginPanel, invokePluginPanelAction };
    const renderDialog = (pluginRevision: number) => (
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[pluginSummary()]}
          availableProviders={[providerSummary("claude")]}
          pluginPanelClient={pluginPanelClient}
          pluginRevision={pluginRevision}
        />
      </I18nProvider>
    );

    const view = render(renderDialog(1));
    expect(
      await screen.findByText("Agent Team settings panel 1"),
    ).toBeInTheDocument();
    expect(renderPluginPanel).toHaveBeenCalledTimes(1);
    expect(renderPluginPanel).toHaveBeenCalledWith(
      "braid.agent-team",
      "agent-team-settings",
      {
        thread_id: null,
        project_id: null,
        surface: "settings_section",
        scope: "global",
        locale: "en",
        tab: null,
      },
    );

    view.rerender(renderDialog(2));
    await waitFor(() => expect(renderPluginPanel).toHaveBeenCalledTimes(2));
    expect(
      await screen.findByText("Agent Team settings panel 2"),
    ).toBeInTheDocument();
  });

  it("switches away from the Agent Team settings section when the plugin deactivates", async () => {
    const view = render(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[pluginSummary()]}
          availableProviders={[providerSummary("claude")]}
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Agent Team" }),
    ).toBeInTheDocument();
    view.rerender(
      <I18nProvider language="en">
        <HostSettingsDialog
          open
          onClose={vi.fn()}
          initialCategory="plugin:braid.agent-team:agent-team"
          plugins={[]}
          descriptor={hostDescriptor()}
        />
      </I18nProvider>,
    );
    expect(
      await screen.findByRole("heading", { level: 2, name: "Appearance" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Agent Team" })).toBeNull();
  });

  it("shows parent worker lineage and lead handoff in the v5 worker detail", () => {
    const child = worker({
      worker_id: "worker-child",
      short_id: "rev-child",
      agent_id: "reviewer",
      title: "Nested review",
      parent_worker_id: "worker-orchestrator",
      depth: 2,
      summarized_to_lead: false,
      auto_feedback: true,
    });
    const rowView = render(
      <I18nProvider>
        <AgentTeamWorkerRow worker={child} onCommand={vi.fn()} />
      </I18nProvider>,
    );
    expect(
      rowView.getByTestId("agent-team-worker-worker-child"),
    ).toHaveTextContent("@reviewer");

    const panelView = render(
      <I18nProvider>
        <AgentTeamWorkerPanel
          threadId="thread-1"
          workerId="worker-child"
          worker={child}
          turns={[]}
          approvals={[]}
          onCommand={vi.fn()}
        />
      </I18nProvider>,
    );
    expect(panelView.getByTestId("agent-team-worker-panel")).toHaveTextContent(
      "Parent worker: worker-orchestrator",
    );
    expect(
      panelView.getByRole("button", { name: "Send summary to lead" }),
    ).toBeInTheDocument();
  });

  it("opens Settings at a plugin's primary section from marketplace Configure with thread context", async () => {
    const user = userEvent.setup();
    const panelPlugin = workspaceNotesPlugin({
      qualified_key: "acme.settings-panel",
      id: "settings-panel",
      publisher: "acme",
      name: "Settings Panel",
      description: "Panel settings.",
      official: false,
      status: "active",
      installed: true,
      enabled: true,
      categories: ["notes"],
      contributes: contributions({
        panels: [],
        settings: [],
        settings_sections: [
          {
            id: "main",
            title: "Panel Settings",
            description: "Panel settings page",
            icon: "terminal",
            order: 10,
            parent_id: null,
            mode: "panel",
            panel_id: "settings-panel",
            setting_keys: [],
            scopes: ["global", "project", "thread"],
            keywords: [],
          },
        ],
      }),
    });
    const harness = installPluginHarness([panelPlugin]);
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("1"),
    );
    await openThread("Auth refactor");

    await user.click(within(sidebar).getByRole("button", { name: "Plugins" }));
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const card = await within(marketplace).findByRole("article", {
      name: "Settings Panel",
    });
    await user.click(card);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Configure" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Panel Settings",
      }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenCalledWith(
        "acme.settings-panel",
        "settings-panel",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
    await user.click(within(dialog).getByRole("button", { name: "Thread" }));
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenLastCalledWith(
        "acme.settings-panel",
        "settings-panel",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "thread",
          locale: "en",
          tab: null,
        },
      ),
    );
    expect(
      screen.queryByRole("region", { name: "Plugin marketplace" }),
    ).toBeNull();
  });

  it("opens the Agent Team plugin settings section from marketplace Configure for the official plugin", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
    );
    await openThread("Auth refactor");

    await user.click(within(sidebar).getByRole("button", { name: "Plugins" }));
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const card = await within(marketplace).findByRole("article", {
      name: "Agent Team",
    });
    await user.click(card);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Configure" }),
    );

    const dialog = await screen.findByRole("dialog", { name: "Settings" });
    expect(
      await within(dialog).findByRole("heading", {
        level: 2,
        name: "Agent Team",
      }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(harness.renderPluginPanel).toHaveBeenCalledWith(
        "braid.agent-team",
        "agent-team-settings",
        {
          thread_id: "thread-1",
          project_id: "proj-1",
          surface: "settings_section",
          scope: "global",
          locale: "en",
          tab: null,
        },
      ),
    );
    expect(
      await within(dialog).findByText("Agent Team settings panel"),
    ).toBeInTheDocument();
  });

  it("closes an open generic plugin_panel tab when its plugin is disabled", async () => {
    const user = userEvent.setup();
    const harness = installPluginHarness();
    const { client } = harness;
    client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
    client.http.listProjects.mockResolvedValue([project()]);
    client.http.listThreads.mockResolvedValue([harnessThread()]);
    client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
    seedThread(client);

    renderApp(client);
    const sidebar = await screen.findByRole("complementary", {
      name: /projects/i,
    });
    await waitFor(() =>
      expect(
        within(sidebar).getByTestId("plugins-installed-count"),
      ).toHaveTextContent("2"),
    );
    await openThread("Auth refactor");

    const pluginsButton = within(sidebar).getByRole("button", {
      name: "Plugins",
    });
    await user.click(pluginsButton);
    const marketplace = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    const notesCard = await within(marketplace).findByRole("article", {
      name: "Workspace Notes",
    });
    await user.click(notesCard);
    await user.click(
      await within(marketplace).findByRole("button", { name: "Open panel" }),
    );
    const pluginWorkbench = await screen.findByRole("region", {
      name: "Workbench panel",
    });
    expect(
      pluginWorkbench.querySelector('[data-workbench-tab-kind="plugin_panel"]'),
    ).not.toBeNull();
    expect(
      await within(pluginWorkbench).findByText("Rendered from plugin tree"),
    ).toBeInTheDocument();

    await user.click(pluginsButton);
    const marketplaceAgain = await screen.findByRole("region", {
      name: "Plugin marketplace",
    });
    await user.click(
      within(marketplaceAgain).getByRole("tab", { name: "Installed" }),
    );
    const toggle = await within(marketplaceAgain).findByRole("switch", {
      name: "Toggle Workspace Notes",
    });
    expect(toggle).toHaveAttribute("aria-checked", "true");
    await user.click(toggle);
    await waitFor(() =>
      expect(toggle).toHaveAttribute("aria-checked", "false"),
    );
    await user.click(
      within(marketplaceAgain).getByRole("button", {
        name: "Back to workspace",
      }),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Plugin marketplace" }),
      ).toBeNull(),
    );
    // The disabled plugin's generic panel tab is gone, hiding the workbench.
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Workbench panel" }),
      ).toBeNull(),
    );
  });
});
