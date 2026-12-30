import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  AttachmentInfo,
  PluginListResponse,
  PluginPanelActionRequest,
  PluginPanelActionResponse,
  PluginPanelRenderRequest,
  PluginPanelRenderResponse,
  PluginSummary,
  Thread,
  ThreadArtifact,
  UsageSummary,
  Workspace,
} from "@braid/protocol-ts";
import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { makeHostDescriptor } from "./host-fixtures";
import {
  createFakeClient,
  dispatched,
  HOST_ID,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

const ROOT = "/worktrees/braid/review";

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
    description: "Multi-agent Agent Team workflows.",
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
          id: "agent-team-settings",
          title: "Agent Team settings",
          ui: "components",
          entry: "ui/settings.json",
        },
      ],
      settings_sections: [
        {
          id: "agent-team",
          title: "Agent Team",
          description: "Manage Team Agents and collaboration policies.",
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
          description: "Manage Team Agents and collaboration policies.",
          icon: "users",
          surfaces: ["palette", "thread_actions", "session_context"],
          action: { kind: "open_settings_section", section_id: "agent-team" },
        },
      ],
      agents: [
        {
          agent_id: "scout",
          display_name: "Scout",
          can_delegate: false,
          max_child_depth: 0,
        },
        {
          agent_id: "orchestrator",
          display_name: "Orchestrator",
          can_delegate: true,
          max_child_depth: 1,
        },
      ],
    }),
    source: { kind: "catalog", location: "braid.agent-team" },
    release_notes: [],
    latest_capabilities: [],
    ...overrides,
  };
}

function agentProfile(
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: "scout",
    display_name: "Scout",
    builtin: true,
    provider: "opencode",
    model: "deepseek-v4.1-flash",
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

const agents: AgentTeamAgentProfile[] = [
  agentProfile({ agent_id: "scout", display_name: "Scout" }),
  agentProfile({
    agent_id: "implementer",
    display_name: "Implementer",
    provider: "claude",
    model: "claude-sonnet-4.6",
    permission_policy: "isolated_write",
    system_prompt: "Implement changes.",
  }),
  agentProfile({
    agent_id: "reviewer",
    display_name: "Reviewer",
    provider: "codex",
    model: "gpt-5.4",
    prefer_heterogeneous: true,
    system_prompt: "Review changes.",
  }),
  agentProfile({
    agent_id: "orchestrator",
    display_name: "Orchestrator",
    provider: "claude",
    model: "claude-sonnet-4.6",
    can_delegate: true,
    max_child_depth: 1,
    system_prompt: "Coordinate child agents.",
  }),
];

const playbooks: AgentTeamPlaybookDefinition[] = [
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

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-impl",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement cursor streaming export",
    provider: "claude",
    provider_session_id: "session-impl",
    model: "claude-sonnet-4.6",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/agent-team-impl",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement cursor streaming export",
      read_scope: ["src/export"],
      write_scope: ["src/export/**"],
      anchor_refs: [],
      verify_commands: ["pnpm test"],
      expected_verdict: "done",
      upstream_worker_ids: ["worker-scout"],
      parent_context_mode: "pinned_artifacts",
      handoff_digest: null,
      artifact_refs: ["artifact-scout"],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "completed",
    verdict: "done",
    result_summary: "Implemented cursor streaming export.",
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: {
      input_tokens: 4000,
      output_tokens: 2000,
      total_tokens: 64200,
      cost_usd: 0.31,
    },
    changed_files: [
      {
        path: "src/export/order_query.rs",
        additions: 96,
        deletions: 28,
      },
    ],
    verification_results: [
      {
        command: "pnpm test",
        exit_code: 0,
        passed: true,
        timed_out: false,
        duration_ms: 3200,
        output_preview: "ok",
        log_blob_sha256: null,
      },
    ],
    routing_note: null,
    review_round: 1,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 4,
    turn_count: 2,
    last_sequence: 9,
    created_at: 1000,
    started_at: 1100,
    finished_at: 5000,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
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
    provider: "opencode",
    model: "deepseek-v4.1-flash",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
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
    verification_results: [],
    summarized_to_lead: true,
    total_usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 18400,
      cost_usd: 0.012,
    },
    result_summary: "Found the export bottleneck.",
  });
}

function reviewerWorker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return worker({
    worker_id: "worker-reviewer",
    short_id: "rev-3",
    agent_id: "reviewer",
    title: "Review cursor export",
    provider: "codex",
    model: "gpt-5.4",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    worktree_branch: null,
    worktree_merge_state: "none",
    verdict: "changes_requested",
    changed_files: [],
    verification_results: [],
    routing_note: "Switched to Codex / gpt-5.4 to avoid upstream Claude.",
    task_packet: {
      ...worker().task_packet,
      goal: "Review @worker:impl-2 changes",
      upstream_worker_ids: ["worker-impl"],
      workspace_from_worker_id: "worker-impl",
    },
    total_usage: {
      input_tokens: 2000,
      output_tokens: 800,
      total_tokens: 28100,
      cost_usd: 0.14,
    },
    ...overrides,
  });
}

function editTool() {
  return {
    tool_call_id: "tool-edit-1",
    name: "edit_file",
    status: "completed" as const,
    output_preview: "Edited src/export/order_query.rs",
    blob_sha256: null,
    category: "file_change" as const,
    title: "Edit src/export/order_query.rs",
    input: JSON.stringify({ path: "src/export/order_query.rs" }),
    started_at: 1200,
    finished_at: 1300,
    metadata: {
      files: [
        {
          path: "src/export/order_query.rs",
          additions: 96,
          deletions: 28,
          is_new: false,
          diff: "@@ -1 +1 @@\n-old\n+new",
        },
      ],
      todos: [],
    },
  };
}

function workerTurns(workerId: string): AgentTeamWorkerTurn[] {
  return [
    {
      turn_id: "wt-1",
      worker_id: workerId,
      ordinal: 1,
      status: "completed",
      user_message: {
        text: "Implement cursor streaming export",
        attachments: [],
      },
      items: [
        {
          item_id: "item-r1",
          ordinal: 1,
          kind: "reasoning",
          segment_id: "r1",
          text: "Read the query loop and index before editing.",
          created_at: 1100,
        },
        {
          item_id: "item-t1",
          ordinal: 2,
          kind: "tool_call",
          tool_call_id: "tool-edit-1",
          text: "edit_file",
          created_at: 1200,
        },
        {
          item_id: "item-a1",
          ordinal: 3,
          kind: "assistant_text",
          segment_id: "a1",
          text: "Implemented the cursor stream.",
          created_at: 1400,
        },
      ],
      tool_calls: [editTool()],
      usage: {
        input_tokens: 2000,
        output_tokens: 800,
        total_tokens: 2800,
        cost_usd: 0.24,
        generation_ms: 4000,
      },
      assistant_message: "Implemented the cursor stream.",
      reasoning_summary: "Read the query loop and index before editing.",
      error_code: null,
      error_message: null,
      auth_required: false,
      created_at: 1000,
      started_at: 1000,
      finished_at: 1600,
      first_token_at: 1050,
    },
    {
      turn_id: "wt-2",
      worker_id: workerId,
      ordinal: 2,
      status: "completed",
      user_message: { text: "Address the review findings", attachments: [] },
      items: [
        {
          item_id: "item-a2",
          ordinal: 1,
          kind: "assistant_text",
          segment_id: "a2",
          text: "Fixed both findings.",
          created_at: 1800,
        },
      ],
      tool_calls: [],
      usage: {
        input_tokens: 500,
        output_tokens: 100,
        total_tokens: 600,
        cost_usd: 0.07,
        generation_ms: 1000,
      },
      assistant_message: "Fixed both findings.",
      reasoning_summary: null,
      error_code: null,
      error_message: null,
      auth_required: false,
      created_at: 1700,
      started_at: 1700,
      finished_at: 1900,
      first_token_at: 1750,
    },
  ];
}

function playbookRun(
  overrides: Partial<AgentTeamPlaybookRun> = {},
): AgentTeamPlaybookRun {
  return {
    playbook_run_id: "prun-1",
    thread_id: "thread-1",
    playbook_id: "feature-flow",
    status: "waiting_gate",
    current_stage_index: 1,
    stages: [
      {
        stage_id: "scout",
        status: "completed",
        worker_id: "worker-scout",
        started_at: 1,
        completed_at: 2,
      },
      {
        stage_id: "plan",
        status: "waiting_gate",
        worker_id: null,
        started_at: 3,
        completed_at: null,
      },
      {
        stage_id: "implement",
        status: "pending",
        worker_id: null,
        started_at: null,
        completed_at: null,
      },
    ],
    review_round: 1,
    review_rounds_limit: 2,
    started_at: 1,
    updated_at: 3,
    completed_at: null,
    ...overrides,
  };
}

function usageSummary(): UsageSummary {
  return {
    days: 30,
    totals: {
      input_tokens: 700,
      output_tokens: 300,
      total_tokens: 1000,
      cost_usd: null,
    },
    cost: { reported_usd: 1.2, reported_turns: 2, missing_turns: 1 },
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
      {
        key: "implementer",
        usage: {
          input_tokens: 200,
          output_tokens: 100,
          total_tokens: 300,
          cost_usd: 0.9,
        },
        cost: { reported_usd: 0.9, reported_turns: 1, missing_turns: 0 },
      },
      {
        key: "reviewer",
        usage: {
          input_tokens: 50,
          output_tokens: 50,
          total_tokens: 100,
          cost_usd: null,
        },
        cost: { reported_usd: 0, reported_turns: 0, missing_turns: 1 },
      },
    ],
    providers: [],
    models: [],
    projects: [],
    daily: [],
    weekly: [],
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

function installHarness() {
  const client = createFakeClient();
  const listPlugins = vi.fn(
    async (): Promise<PluginListResponse> => ({
      revision: 1,
      plugins: [pluginSummary()],
      catalog_sources: ["bundled"],
    }),
  );
  const renderPluginPanel = vi.fn(
    async (
      _key: string,
      _panelId: string,
      _request?: PluginPanelRenderRequest,
    ): Promise<PluginPanelRenderResponse> => ({
      title: "Agent Team settings",
      nodes: [],
      updated_at: 1,
    }),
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
  const getUsage = vi.fn(async () => usageSummary());
  const listAgentTeamAgents = vi.fn(async () => agents);
  const listAgentTeamPlaybooks = vi.fn(async () => playbooks);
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
  Object.assign(client.http, {
    listPlugins,
    renderPluginPanel,
    invokePluginPanelAction,
    getPluginSettings: vi.fn(async (key: string) => ({
      qualified_key: key,
      values: {},
    })),
    updatePluginSettings: vi.fn(
      async (key: string, request: { values: unknown }) => ({
        qualified_key: key,
        values: request.values,
      }),
    ),
    disablePlugin: vi.fn(),
    enablePlugin: vi.fn(),
    validatePlugin: vi.fn(),
    installPlugin: vi.fn(),
    updatePlugin: vi.fn(),
    rollbackPlugin: vi.fn(),
    uninstallPlugin: vi.fn(),
    listAgentExtensions: vi.fn(async () => ({
      supported: false,
      extensions: [],
    })),
    listAgentTeamAgents,
    listAgentTeamPlaybooks,
    getUsage,
    listThreadArtifacts: vi.fn(async () => []),
  });
  Object.assign(client, { agentTeamWorkerTurns });
  return { client, getUsage, agentTeamWorkerTurns };
}

function eventEmitter(client: ReturnType<typeof createFakeClient>) {
  let seq = 100;
  return (
    event:
      | Parameters<NonNullable<ReturnType<typeof createFakeClient>["emit"]>>[0]
      | unknown,
  ) => {
    act(() => {
      client.emit({
        seq: seq++,
        stream_id: HOST_ID,
        event: event as never,
      });
    });
  };
}

function seedHarnessThread(
  client: ReturnType<typeof createFakeClient>,
  options: {
    workers?: AgentTeamWorkerSummary[];
    artifacts?: ThreadArtifact[];
    playbookRuns?: AgentTeamPlaybookRun[];
  } = {},
): Thread {
  return seedThread(
    client,
    { title: "Auth refactor" },
    {
      agentTeamWorkers: options.workers,
      threadArtifacts: options.artifacts,
      playbookRuns: options.playbookRuns,
    },
  );
}

async function renderAndOpen(
  client: ReturnType<typeof createFakeClient>,
): Promise<HTMLElement> {
  client.store.setHostDescriptor(HOST_ID, pluginDescriptor());
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.listThreads.mockResolvedValue([harnessThread()]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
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
  return sidebar;
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("Agent Team v5 end-to-end integration", () => {
  it("pins a Scout report artifact into the Task Packet drawer and dispatches @implementer", async () => {
    const user = userEvent.setup();
    const { client } = installHarness();
    const scout = scoutWorker();
    seedHarnessThread(client, { workers: [scout] });
    await renderAndOpen(client);

    const scoutRow = await screen.findByTestId(
      "agent-team-worker-worker-scout",
    );
    await user.click(within(scoutRow).getByRole("button", { name: "Pin" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_artifact_upsert")).toHaveLength(1),
    );
    const upsert = dispatched(client, "thread_artifact_upsert")[0];
    expect(upsert).toMatchObject({
      method: "thread_artifact_upsert",
      thread_id: "thread-1",
      path: `${ROOT}/docs/scout-report-w1.md`,
      title: "scout-report-w1.md",
      kind: "report",
      source: "agent_worker",
      source_worker_id: "worker-scout",
      pinned: true,
    });

    const artifact: ThreadArtifact = {
      artifact_id: "artifact-scout",
      thread_id: "thread-1",
      path: String(upsert.path),
      title: String(upsert.title),
      kind: "report",
      source: "agent_worker",
      source_worker_id: "worker-scout",
      pinned: true,
      created_at: 100,
      updated_at: 200,
    };
    const emit = eventEmitter(client);
    emit({ type: "thread_artifact_updated", artifact });

    const composer = await screen.findByLabelText("Message");
    await user.click(composer);
    await user.keyboard("@implementer use @worker:scout-1 findings");
    const capsule = await screen.findByTestId("task-packet-capsule");
    expect(capsule).toHaveTextContent("Dispatch to @implementer");
    await user.click(capsule);
    const drawer = await screen.findByRole("dialog", { name: "Task Packet" });
    const artifactCheckbox = within(drawer).getByRole("checkbox", {
      name: "Artifact: scout-report-w1.md",
    });
    expect(artifactCheckbox).toBeChecked();
    expect(
      within(drawer).getByRole("checkbox", {
        name: "Upstream @worker:scout-1",
      }),
    ).toBeChecked();
    await user.keyboard("{Escape}");
    await waitFor(() =>
      expect(screen.queryByTestId("task-packet-drawer")).toBeNull(),
    );

    await user.click(composer);
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "agent_team_worker_spawn")).toHaveLength(1),
    );
    const spawn = dispatched(client, "agent_team_worker_spawn")[0];
    expect(spawn).toMatchObject({
      method: "agent_team_worker_spawn",
      thread_id: "thread-1",
      trigger_source: "user_mention",
      targets: [
        expect.objectContaining({
          agent_id: "implementer",
          permission_policy: "isolated_write",
          isolation_mode: "isolated_worktree",
          task_packet: expect.objectContaining({
            artifact_refs: ["artifact-scout"],
            upstream_worker_ids: ["worker-scout"],
            parent_context_mode: "summary_and_pinned_artifacts",
          }),
        }),
      ],
    });
  });

  it("renders multi-turn worker detail and routes changes_requested back to the original worker", async () => {
    const user = userEvent.setup();
    const { client } = installHarness();
    const implementer = worker();
    const reviewer = reviewerWorker();
    seedHarnessThread(client, { workers: [implementer, reviewer] });
    client.store.applyAgentTeamWorkerTurns(HOST_ID, {
      worker_id: implementer.worker_id,
      turns: workerTurns(implementer.worker_id),
      hot: null,
    });
    await renderAndOpen(client);

    const implementerRow = await screen.findByTestId(
      "agent-team-worker-worker-impl",
    );
    await user.click(
      within(implementerRow).getByTestId("agent-team-worker-open-worker-impl"),
    );
    const panel = await screen.findByTestId("agent-team-worker-panel");
    expect(
      await within(panel).findByText("Turn #1 · Initial dispatch"),
    ).toBeVisible();
    expect(within(panel).getByText("Turn #2 · Follow-up")).toBeVisible();
    expect(
      within(panel).getByText("Implemented the cursor stream."),
    ).toBeVisible();
    expect(within(panel).getByText("Fixed both findings.")).toBeVisible();

    const firstTurn = panel.querySelector(
      '[data-agent-worker-turn="wt-1"]',
    ) as HTMLElement;
    expect(firstTurn).not.toBeNull();
    const thought = firstTurn.querySelector("[data-work-reasoning]");
    expect(thought).not.toBeNull();
    expect(thought).toHaveTextContent(
      "Read the query loop and index before editing.",
    );
    await user.click(thought?.querySelector("summary") as HTMLElement);
    expect(
      within(firstTurn).getByText(
        /Read the query loop and index before editing\./,
      ),
    ).toBeVisible();

    const workLog = firstTurn.querySelector("[data-work-fold]") as HTMLElement;
    expect(workLog).not.toBeNull();
    await user.click(
      workLog.querySelector("[data-work-log-summary]") as HTMLElement,
    );
    const toolTitle = await within(firstTurn).findByText(
      "Edit src/export/order_query.rs",
    );
    await user.click(toolTitle.closest("button") as HTMLElement);
    expect(await within(firstTurn).findByText("+new")).toBeVisible();

    const followup = within(panel).getByLabelText(
      "Follow up with Agent Worker",
    );
    await user.type(followup, "Verify the follow-up");
    await user.click(
      within(panel).getByRole("button", { name: "Send follow-up" }),
    );
    await waitFor(() =>
      expect(dispatched(client, "agent_team_worker_followup")).toHaveLength(1),
    );
    expect(dispatched(client, "agent_team_worker_followup")[0]).toMatchObject({
      method: "agent_team_worker_followup",
      thread_id: "thread-1",
      worker_id: "worker-impl",
      text: "Verify the follow-up",
    });

    const reviewerRow = screen.getByTestId("agent-team-worker-worker-reviewer");
    await user.click(
      within(reviewerRow).getByTestId("agent-team-worker-open-worker-reviewer"),
    );
    const reviewerPanel = await screen.findByTestId("agent-team-worker-panel");
    expect(reviewerPanel).toHaveTextContent("codex / gpt-5.4");
    await user.click(
      within(reviewerPanel).getByTestId("agent-worker-packet-toggle"),
    );
    expect(
      within(reviewerPanel).getByTestId("agent-worker-task-packet"),
    ).toHaveTextContent(
      "Switched to Codex / gpt-5.4 to avoid upstream Claude.",
    );
    await user.click(
      within(reviewerRow).getByRole("button", {
        name: "Send back to @implementer (#Wimpl-2)",
      }),
    );
    const composer = await screen.findByLabelText("Message");
    await waitFor(() =>
      expect(composer.textContent).toContain(
        "@worker:impl-2 Address the review findings from @worker:rev-3",
      ),
    );
    await user.click(composer);
    await user.keyboard("{Enter}");
    await waitFor(() =>
      expect(dispatched(client, "agent_team_worker_followup")).toHaveLength(2),
    );
    expect(
      dispatched(client, "agent_team_worker_followup").at(-1),
    ).toMatchObject({
      method: "agent_team_worker_followup",
      worker_id: "worker-impl",
      text: "Address the review findings from @worker:rev-3 and rerun verification.",
    });
  });

  it("renders Playbook progress and UsagePanel BY AGENT for the active workflow", async () => {
    const user = userEvent.setup();
    const { client } = installHarness();
    seedHarnessThread(client, { playbookRuns: [playbookRun()] });
    const sidebar = await renderAndOpen(client);

    const bar = await screen.findByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-playbook-id", "feature-flow");
    expect(bar).toHaveAttribute("data-playbook-status", "waiting_gate");
    expect(await within(bar).findByText("Confirm Plan")).toBeVisible();
    expect(within(bar).getByText("Scout")).toBeVisible();
    expect(within(bar).getByText("Implement")).toBeVisible();
    expect(within(bar).getByText("Rework 1/2")).toBeVisible();
    await user.click(
      within(bar).getByRole("button", { name: "Confirm and continue" }),
    );
    await waitFor(() =>
      expect(
        dispatched(client, "agent_team_playbook_run_advance"),
      ).toHaveLength(1),
    );
    expect(
      dispatched(client, "agent_team_playbook_run_advance")[0],
    ).toMatchObject({
      method: "agent_team_playbook_run_advance",
      thread_id: "thread-1",
      playbook_run_id: "prun-1",
    });

    await user.click(within(sidebar).getByRole("button", { name: "Usage" }));
    const usage = await screen.findByRole("region", { name: "Usage" });
    await within(usage).findByText("Total tokens");
    expect(
      within(usage).getByRole("heading", { name: "By Agent" }),
    ).toBeVisible();
    const byAgent = within(usage).getByRole("list", { name: "By Agent" });
    expect(byAgent).toHaveTextContent("@implementer");
    expect(byAgent).toHaveTextContent("@reviewer");
    expect(byAgent).toHaveTextContent("Main Session");
    const sourceTabs = within(usage).getByRole("tablist", {
      name: "Usage source",
    });
    expect(
      within(sourceTabs).getByRole("tab", { name: "Agent Team only" }),
    ).toBeInTheDocument();
  });
});
