import type { ComposerDefaultPreferences } from "@braid/client-runtime";
import type {
  AgentTeamAgentProfile,
  AgentTeamAgentUpsertInput,
  AgentTeamPlaybookDefinition,
  AgentTeamWorkerSummary,
  HostDescriptor,
  Thread,
  ThreadTeamMode,
  Workspace,
} from "@braid/protocol-ts";
import { QueryClient as TanStackQueryClient } from "@tanstack/react-query";
import {
  act,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { useProjectActions } from "../app/use-project-actions";
import { Composer, type ComposerDraft } from "../features/thread/Composer";
import { makeHostDescriptor } from "./host-fixtures";

function provider(
  providerId: string,
  displayName: string,
  models: HostDescriptor["available_providers"][number]["models"],
): HostDescriptor["available_providers"][number] {
  return {
    provider_id: providerId,
    display_name: displayName,
    version: null,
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
      permission_modes: [
        "supervised",
        "auto_accept_edits",
        "auto",
        "full_access",
      ],
    },
    models,
  };
}

function model(
  modelId: string,
  label: string,
  overrides: Partial<
    HostDescriptor["available_providers"][number]["models"][number]
  > = {},
) {
  return {
    model_id: modelId,
    display_name: label,
    reasoning_efforts: ["low", "medium", "high", "xhigh"],
    default_reasoning_effort: "medium",
    ...overrides,
  };
}

function descriptor(): HostDescriptor {
  return makeHostDescriptor({
    host_id: "host-1",
    display_name: "Local",
    server_version: "1",
    available_providers: [
      provider("claude", "Claude", [
        model("claude-model-1", "Claude Model 1"),
        model("claude-model-2", "Claude Model 2"),
      ]),
      provider("codex", "Codex", [
        model("codex-model-1", "Codex Model 1"),
        model("codex-model-2", "Codex Model 2"),
      ]),
    ],
    capabilities: {
      supports_pty: true,
      supports_paginated_diff: true,
      supports_attachments: true,
      max_attachment_bytes: 1_000_000,
    },
  });
}

function threadFixture(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Orchestrator",
    status: "idle",
    provider: "claude",
    provider_session_id: null,
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    team_mode: "standard",
    ...overrides,
  };
}

function workspaceFixture(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "worktree",
    status: "active",
    branch_name: "braid/orchestrator",
    worktree_path: "/worktrees/braid/orchestrator",
    created_at: 1,
    updated_at: 1,
  };
}

function agent(
  agentId: string,
  overrides: Partial<AgentTeamAgentProfile> = {},
): AgentTeamAgentProfile {
  return {
    agent_id: agentId,
    display_name: agentId.charAt(0).toUpperCase() + agentId.slice(1),
    builtin: true,
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy:
      agentId === "implementer" || agentId === "orchestrator"
        ? "isolated_write"
        : "read_only",
    prefer_heterogeneous: agentId === "reviewer",
    system_prompt: "",
    updated_at: 1,
    can_delegate: agentId === "orchestrator",
    max_child_depth: agentId === "orchestrator" ? 2 : 0,
    ...overrides,
  };
}

const agents: AgentTeamAgentProfile[] = [
  agent("orchestrator", { provider: "claude", model: "claude-model-1" }),
  agent("scout", {
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "low",
  }),
  agent("implementer", {
    provider: "claude",
    model: "claude-model-1",
    reasoning_effort: "medium",
  }),
  agent("reviewer", {
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "high",
  }),
];

const playbooks: AgentTeamPlaybookDefinition[] = [
  {
    playbook_id: "feature-flow",
    display_name: "Feature Flow",
    description: "Research, plan, implement and review.",
    builtin: true,
    stages: [],
  },
];

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-2",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement export",
    provider: "claude",
    provider_session_id: null,
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/agent-team-w2",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement export",
      read_scope: [],
      write_scope: [],
      anchor_refs: [],
      verify_commands: [],
      expected_verdict: null,
      upstream_worker_ids: [],
      parent_context_mode: "none",
      handoff_digest: null,
      artifact_refs: [],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "running",
    verdict: null,
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: null,
    changed_files: [],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1,
    started_at: null,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: false,
    playbook_run_id: null,
    direction: null,
    latest_progress: null,
    ...overrides,
  };
}

function renderComposer(
  overrides: {
    teamMode?: ThreadTeamMode;
    thread?: Thread;
    descriptor?: HostDescriptor;
    agentTeamAgents?: readonly AgentTeamAgentProfile[];
    agentTeamWorkers?: readonly AgentTeamWorkerSummary[];
    onTeamModeChange?: (
      mode: ThreadTeamMode,
    ) => Promise<boolean | unknown> | unknown;
    onUpsertAgentTeamAgent?: (
      input: AgentTeamAgentUpsertInput,
    ) => Promise<unknown> | unknown;
    onOpenAgentTeamSettings?: () => void;
    onDefaultsChange?: (defaults: ComposerDefaultPreferences) => void;
    onSubmit?: (draft: ComposerDraft) => void;
  } = {},
) {
  const onSubmit = vi.fn(overrides.onSubmit ?? (() => undefined));
  render(
    <Composer
      thread={
        overrides.thread ?? threadFixture({ team_mode: overrides.teamMode })
      }
      descriptor={overrides.descriptor ?? descriptor()}
      running={false}
      onSubmit={onSubmit}
      workspace={workspaceFixture()}
      teamMode={overrides.teamMode}
      onTeamModeChange={overrides.onTeamModeChange}
      onUpsertAgentTeamAgent={overrides.onUpsertAgentTeamAgent}
      onOpenAgentTeamSettings={overrides.onOpenAgentTeamSettings}
      onDefaultsChange={overrides.onDefaultsChange}
      agentTeamAgents={overrides.agentTeamAgents ?? agents}
      agentTeamPlaybooks={playbooks}
      agentTeamWorkers={overrides.agentTeamWorkers ?? []}
    />,
  );
  return { onSubmit };
}

describe("Composer Agent Team model picker", () => {
  it("shows the read-only role overview and edits one role through point-pick saves", async () => {
    const user = userEvent.setup();
    const onUpsertAgentTeamAgent = vi.fn(
      async (input: AgentTeamAgentUpsertInput) => input,
    );
    renderComposer({
      teamMode: "orchestrator",
      onUpsertAgentTeamAgent,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));

    const rail = await screen.findByRole("listbox", { name: "Agents" });
    const railOptions = within(rail).getAllByRole("option");
    expect(railOptions[0]).toHaveAccessibleName("Agent Team (Orchestrator)");
    expect(railOptions[0]).toHaveAttribute("aria-selected", "true");

    const overview = screen.getByTestId("agent-team-overview");
    expect(screen.queryByTestId("agent-team-role-editor")).toBeNull();
    expect(screen.queryByRole("button", { name: /Back/ })).toBeNull();
    expect(overview.querySelector("select")).toBeNull();
    expect(document.querySelector("select")).toBeNull();

    const roleIds = ["orchestrator", "scout", "implementer", "reviewer"];
    expect(screen.getByTestId("agent-team-mode-tag")).toHaveTextContent(
      "Current mode",
    );
    expect(screen.getByRole("button", { name: "✓ In use" })).toBeDisabled();
    for (const [index, id] of roleIds.entries()) {
      const row = screen.getByTestId(`agent-team-role-${id}`);
      expect(row).toHaveTextContent(`@${id}`);
      expect(row.querySelector("[data-agent-logo]")).not.toBeNull();
      const rowButtons = within(overview).getAllByRole("button");
      expect(row).toBe(rowButtons[index + 1]);
    }
    expect(screen.getByTestId("agent-team-role-implementer")).toHaveTextContent(
      "claude-model-1",
    );
    expect(screen.getByTestId("agent-team-role-implementer")).toHaveTextContent(
      "Medium",
    );
    expect(
      screen.getByText(
        "Changes save automatically to the global Agent Team configuration",
      ),
    ).toBeVisible();
    expect(onUpsertAgentTeamAgent).not.toHaveBeenCalled();

    await user.click(screen.getByTestId("agent-team-role-implementer"));
    const editor = await screen.findByTestId("agent-team-role-editor");
    expect(screen.queryByTestId("agent-team-overview")).toBeNull();
    expect(editor.querySelector("select")).toBeNull();
    expect(
      within(editor).getByRole("button", { name: /@implementer/ }),
    ).toHaveTextContent("‹ Back · @implementer");

    const providerGroup = within(editor).getByRole("group", {
      name: "Provider",
    });
    const claudeProvider = within(providerGroup).getByRole("button", {
      name: /Claude/,
    });
    const codexProvider = within(providerGroup).getByRole("button", {
      name: /Codex/,
    });
    expect(claudeProvider).toHaveAttribute("aria-pressed", "true");
    expect(claudeProvider.querySelector("[data-agent-logo]")).not.toBeNull();
    expect(codexProvider.querySelector("[data-agent-logo]")).not.toBeNull();

    const modelList = within(editor).getByRole("listbox", { name: "Models" });
    const secondModel = within(modelList).getByRole("button", {
      name: /Claude Model 2/,
    });
    await user.click(secondModel);
    expect(onUpsertAgentTeamAgent).toHaveBeenCalledWith({
      agent_id: "implementer",
      model: "claude-model-2",
    });
    expect(secondModel).toHaveAttribute("aria-pressed", "true");

    await user.click(within(editor).getByRole("button", { name: "High" }));
    expect(onUpsertAgentTeamAgent).toHaveBeenLastCalledWith({
      agent_id: "implementer",
      reasoning_effort: "high",
    });

    await user.click(codexProvider);
    expect(onUpsertAgentTeamAgent).toHaveBeenLastCalledWith({
      agent_id: "implementer",
      provider: "codex",
      model: "codex-model-1",
    });
    await waitFor(() =>
      expect(
        within(
          within(editor).getByRole("listbox", { name: "Models" }),
        ).getByRole("button", { name: /Codex Model 1/ }),
      ).toHaveAttribute("aria-pressed", "true"),
    );

    await user.click(
      within(editor).getByRole("button", { name: /@implementer/ }),
    );
    await user.click(screen.getByTestId("agent-team-role-orchestrator"));
    await user.click(
      within(
        within(screen.getByTestId("agent-team-role-editor")).getByRole(
          "listbox",
          { name: "Models" },
        ),
      ).getByRole("button", { name: /Claude Model 2/ }),
    );
    await user.click(screen.getByRole("button", { name: "Models" }));
    await waitFor(() =>
      expect(document.getElementById("composer-model")).toHaveTextContent(
        "claude-model-2",
      ),
    );
    expect(document.getElementById("composer-model")).toHaveTextContent(
      "Orchestrator",
    );
  });

  it("enables orchestrator mode from the overview and updates the trigger capsule", async () => {
    const user = userEvent.setup();
    const onTeamModeChange = vi.fn();
    renderComposer({
      teamMode: "standard",
      onTeamModeChange,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(rail).getByRole("option", { name: "Agent Team (Orchestrator)" }),
    );
    expect(screen.getByTestId("agent-team-overview")).toBeVisible();
    expect(screen.queryByTestId("agent-team-mode-tag")).toBeNull();
    const enable = screen.getByRole("button", { name: "Enable mode" });
    expect(enable).toBeEnabled();

    await user.click(enable);
    expect(onTeamModeChange).toHaveBeenCalledWith("orchestrator");
    await waitFor(() =>
      expect(screen.queryByTestId("agent-team-overview")).toBeNull(),
    );

    const trigger = document.getElementById("composer-model") as HTMLElement;
    expect(trigger).toHaveTextContent("Orchestrator");
    expect(trigger).toHaveTextContent("claude-model-1");
    expect(trigger).toHaveTextContent("▾");
    expect(trigger.className).toContain("text-accent");
    expect(
      trigger.querySelector('svg[data-agent-logo="claude"]'),
    ).not.toBeNull();

    await user.click(trigger);
    expect(await screen.findByTestId("agent-team-overview")).toBeVisible();
    expect(screen.getByTestId("agent-team-mode-tag")).toHaveTextContent(
      "Current mode",
    );
    expect(screen.getByRole("button", { name: "✓ In use" })).toBeDisabled();
  });

  it("switches back to standard when a single model is picked in orchestrator mode", async () => {
    const user = userEvent.setup();
    const onTeamModeChange = vi.fn();
    renderComposer({
      teamMode: "orchestrator",
      onTeamModeChange,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(rail).getByRole("option", { name: "Claude" }));

    const models = await screen.findByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model 1/ }),
    );
    expect(onTeamModeChange).toHaveBeenCalledWith("standard");
    const trigger = document.getElementById("composer-model") as HTMLElement;
    expect(trigger).not.toHaveTextContent("Orchestrator");
    expect(trigger).toHaveTextContent("Claude Model 1");
  });

  it("opens Agent Team settings from the overview footer", async () => {
    const user = userEvent.setup();
    const onOpenAgentTeamSettings = vi.fn();
    renderComposer({
      teamMode: "orchestrator",
      onOpenAgentTeamSettings,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    await screen.findByTestId("agent-team-overview");
    await user.click(
      screen.getByRole("button", { name: "Collaboration policy ↗" }),
    );
    expect(onOpenAgentTeamSettings).toHaveBeenCalledTimes(1);
    expect(screen.queryByTestId("agent-team-overview")).toBeNull();
  });

  it("shows only the selected role model's supported thinking efforts", async () => {
    const user = userEvent.setup();
    const highMaxDescriptor = makeHostDescriptor({
      host_id: "host-1",
      display_name: "Local",
      server_version: "1",
      available_providers: [
        provider("claude", "Claude", [
          model("claude-model-1", "Claude Model 1", {
            reasoning_efforts: ["high", "max"],
            default_reasoning_effort: "high",
          }),
        ]),
      ],
      capabilities: {
        supports_pty: true,
        supports_paginated_diff: true,
        supports_attachments: true,
        max_attachment_bytes: 1_000_000,
      },
    });
    renderComposer({
      teamMode: "orchestrator",
      descriptor: highMaxDescriptor,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    await screen.findByTestId("agent-team-overview");
    await user.click(screen.getByTestId("agent-team-role-implementer"));
    const editor = await screen.findByTestId("agent-team-role-editor");
    expect(within(editor).getByRole("button", { name: "High" })).toBeVisible();
    expect(within(editor).getByRole("button", { name: "Max" })).toBeVisible();
    expect(within(editor).queryByRole("button", { name: "Medium" })).toBeNull();
  });

  it("corrects the role effort when switching to a model without the current effort", async () => {
    const user = userEvent.setup();
    const onUpsertAgentTeamAgent = vi.fn(
      async (input: AgentTeamAgentUpsertInput) => input,
    );
    const descriptorWithNarrowModel = makeHostDescriptor({
      host_id: "host-1",
      display_name: "Local",
      server_version: "1",
      available_providers: [
        provider("claude", "Claude", [
          model("claude-model-1", "Claude Model 1"),
          model("claude-model-2", "Claude Model 2", {
            reasoning_efforts: ["high", "low"],
            default_reasoning_effort: "high",
          }),
        ]),
        provider("codex", "Codex", [
          model("codex-model-1", "Codex Model 1", {
            reasoning_efforts: ["low"],
            default_reasoning_effort: "low",
          }),
        ]),
      ],
      capabilities: {
        supports_pty: true,
        supports_paginated_diff: true,
        supports_attachments: true,
        max_attachment_bytes: 1_000_000,
      },
    });
    renderComposer({
      teamMode: "orchestrator",
      descriptor: descriptorWithNarrowModel,
      onUpsertAgentTeamAgent,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    await screen.findByTestId("agent-team-overview");
    await user.click(screen.getByTestId("agent-team-role-implementer"));
    const editor = await screen.findByTestId("agent-team-role-editor");
    await user.click(
      within(within(editor).getByRole("listbox", { name: "Models" })).getByRole(
        "button",
        { name: /Claude Model 2/ },
      ),
    );
    expect(onUpsertAgentTeamAgent).toHaveBeenLastCalledWith({
      agent_id: "implementer",
      model: "claude-model-2",
      reasoning_effort: "high",
    });
    expect(onUpsertAgentTeamAgent).not.toHaveBeenCalledWith(
      expect.objectContaining({ reasoning_effort: "medium" }),
    );

    await user.click(
      within(within(editor).getByRole("group", { name: "Provider" })).getByRole(
        "button",
        { name: /Codex/ },
      ),
    );
    expect(onUpsertAgentTeamAgent).toHaveBeenLastCalledWith({
      agent_id: "implementer",
      provider: "codex",
      model: "codex-model-1",
      reasoning_effort: "low",
    });
  });

  it("keeps the minimal composer toolbar without an extra mode or transfer button", () => {
    renderComposer({ teamMode: "standard" });
    const composer = screen.getByLabelText("Message");
    const form = composer.closest("form") as HTMLElement;
    const labels = within(form)
      .getAllByRole("button")
      .map(
        (button) =>
          button.getAttribute("aria-label") ?? button.textContent ?? "",
      );
    expect(
      labels.some((label) =>
        /transfer|switch mode|切换模式|切换协作|Enable mode/i.test(label),
      ),
    ).toBe(false);
    expect(labels.some((label) => /^orchestrator$/i.test(label.trim()))).toBe(
      false,
    );
  });
});

describe("Composer Agent Team mentions", () => {
  it("shows only built-in roles and active direction workers", async () => {
    const user = userEvent.setup();
    renderComposer({
      agentTeamAgents: [
        ...agents,
        agent("custom", { display_name: "Custom", builtin: false }),
      ],
      agentTeamWorkers: [
        worker({
          worker_id: "worker-2",
          short_id: "impl-2",
          agent_id: "implementer",
          direction: "ui-panel",
          status: "running",
        }),
        worker({
          worker_id: "worker-3",
          short_id: "impl-3",
          agent_id: "implementer",
          direction: "auth-api",
          status: "waiting_decision",
        }),
        worker({
          worker_id: "worker-4",
          short_id: "impl-4",
          agent_id: "implementer",
          direction: "old-ui",
          status: "completed",
        }),
      ],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@");
    const list = await screen.findByRole("listbox", {
      name: "Skills and commands",
    });
    await within(list).findByRole("group", { name: "Team Agents" });
    expect(within(list).queryByRole("group", { name: "Playbooks" })).toBeNull();

    const teamAgents = within(list).getByRole("group", {
      name: "Team Agents",
    });
    const teamOptions = within(teamAgents).getAllByRole("option");
    expect(teamOptions).toHaveLength(4);
    expect(
      within(teamAgents).queryByRole("option", { name: /@custom/ }),
    ).toBeNull();

    const workers = within(list).getByRole("group", {
      name: "Agent Workers",
    });
    expect(
      within(workers).getByRole("option", { name: /@implementer\/ui-panel/ }),
    ).toBeInTheDocument();
    expect(
      within(workers).getByRole("option", { name: /@implementer\/auth-api/ }),
    ).toBeInTheDocument();
    expect(
      within(workers).queryByRole("option", { name: /@implementer\/old-ui/ }),
    ).toBeNull();
    expect(
      within(workers).queryByRole("option", { name: /@worker:impl-4/ }),
    ).toBeNull();
  });

  it("steers an active worker and follows up a finished worker via @agent/direction", async () => {
    const user = userEvent.setup();
    const activeWorker = worker({
      direction: "ui-panel",
      status: "running",
    });
    const { onSubmit } = renderComposer({
      agentTeamWorkers: [activeWorker],
    });
    const composer = screen.getByLabelText("Message");

    await user.type(composer, "@implementer/ui-panel keep going");
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalled());
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft.agentTeamDispatch).toMatchObject({
      kind: "worker",
      shortId: "implementer/ui-panel",
      workerId: "worker-2",
      text: "keep going",
    });

    const runCommand = vi.fn(async () => ({ ok: true }));
    const setup = (workers: AgentTeamWorkerSummary[]) => {
      const queryClient = new TanStackQueryClient();
      const client = {
        hostId: "host-1",
        store: {
          getState: () => ({
            hosts: {
              "host-1": {
                agentTeamWorkers: { "thread-1": workers },
                threads: [],
              },
            },
          }),
          setThreads: vi.fn(),
        },
        http: {},
        submit: vi.fn(),
      };
      const input = {
        client,
        queryClient,
        noProjectKey: ["no-project"],
        resolvedComposerDefaults: {
          providerId: "claude",
          modelId: "claude-model-1",
          reasoningEffort: "high",
          permissionMode: "supervised",
        },
        newThreadProjectTarget: null,
        selectedThread: threadFixture({ team_mode: "standard" }),
        projects: [],
        threadsByProject: {},
        turnsByThread: {},
        selectThread: vi.fn(),
        revealProject: vi.fn(),
        runCommand,
        setAtHome: vi.fn(),
        setNewThreadProjectId: vi.fn(),
        setExplicitProjectId: vi.fn(),
        setExplicitThreadId: vi.fn(),
        setCommandError: vi.fn(),
        setNewProjectOpen: vi.fn(),
      } as unknown as Parameters<typeof useProjectActions>[0];
      return renderHook(() => useProjectActions(input));
    };

    const active = setup([activeWorker]);
    await act(async () => {
      expect(await active.result.current.submitMessage(draft)).toBe(true);
    });
    expect(active.result.current).toBeDefined();
    expect(runCommand).toHaveBeenCalledWith({
      method: "agent_team_worker_steer",
      thread_id: "thread-1",
      worker_id: "worker-2",
      text: "keep going",
    });

    runCommand.mockClear();
    const finished = setup([
      worker({
        direction: "ui-panel",
        status: "completed",
        finished_at: 2,
      }),
    ]);
    await act(async () => {
      expect(await finished.result.current.submitMessage(draft)).toBe(true);
    });
    expect(runCommand).toHaveBeenCalledWith({
      method: "agent_team_worker_followup",
      thread_id: "thread-1",
      worker_id: "worker-2",
      text: "keep going",
    });
  });
});

describe("Orchestrator mode submit and rollback", () => {
  it("submits a new orchestrator draft with the built-in orchestrator profile posture", async () => {
    const user = userEvent.setup();
    const orchestratorAgents = [
      agent("orchestrator", {
        provider: "codex",
        model: "codex-model-2",
        reasoning_effort: "low",
      }),
      ...agents.slice(1),
    ];
    const { onSubmit } = renderComposer({
      teamMode: "orchestrator",
      thread: threadFixture({
        thread_id: "",
        team_mode: "orchestrator",
        provider: "claude",
        model: "claude-model-1",
        reasoning_effort: "high",
      }),
      agentTeamAgents: orchestratorAgents,
    });

    const composer = screen.getByLabelText("Message");
    await user.type(composer, "kick off the workflow");
    await user.keyboard("{Escape}{Enter}");
    await waitFor(() => expect(onSubmit).toHaveBeenCalledTimes(1));
    const draft = onSubmit.mock.calls[0]?.[0] as ComposerDraft;
    expect(draft).toMatchObject({
      provider: "codex",
      model: "codex-model-2",
      reasoningEffort: "low",
      teamMode: "orchestrator",
    });
  });

  it("keeps orchestrator mode and reverts the model when switching back to standard is rejected", async () => {
    const user = userEvent.setup();
    const onTeamModeChange = vi.fn(async () => ({ ok: false }));
    const onDefaultsChange = vi.fn();
    renderComposer({
      teamMode: "orchestrator",
      onTeamModeChange,
      onDefaultsChange,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(rail).getByRole("option", { name: "Claude" }));

    const models = await screen.findByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model 2/ }),
    );
    expect(onTeamModeChange).toHaveBeenCalledWith("standard");

    const trigger = document.getElementById("composer-model") as HTMLElement;
    await waitFor(() => expect(trigger).toHaveTextContent("Orchestrator"));
    expect(trigger).not.toHaveTextContent("Claude Model 2");
    expect(trigger).toHaveTextContent("claude-model-1");
    expect(onDefaultsChange).not.toHaveBeenCalled();
  });

  it("switches to standard and records defaults when the async mode change succeeds", async () => {
    const user = userEvent.setup();
    const onTeamModeChange = vi.fn(async () => ({ ok: true }));
    const onDefaultsChange = vi.fn();
    renderComposer({
      teamMode: "orchestrator",
      onTeamModeChange,
      onDefaultsChange,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(within(rail).getByRole("option", { name: "Claude" }));

    const models = await screen.findByRole("listbox", { name: "Models" });
    await user.click(
      within(models).getByRole("option", { name: /Claude Model 2/ }),
    );
    expect(onTeamModeChange).toHaveBeenCalledWith("standard");

    const trigger = document.getElementById("composer-model") as HTMLElement;
    await waitFor(() => expect(trigger).toHaveTextContent("Claude Model 2"));
    expect(trigger).not.toHaveTextContent("Orchestrator");
    expect(onDefaultsChange).toHaveBeenCalledWith(
      expect.objectContaining({
        providerId: "claude",
        modelId: "claude-model-2",
      }),
    );
  });

  it("rolls back optimistic orchestrator enabling when the mode change is rejected", async () => {
    const user = userEvent.setup();
    const onTeamModeChange = vi.fn(async () => false);
    renderComposer({
      teamMode: "standard",
      onTeamModeChange,
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(rail).getByRole("option", { name: "Agent Team (Orchestrator)" }),
    );
    await user.click(screen.getByRole("button", { name: "Enable mode" }));
    expect(onTeamModeChange).toHaveBeenCalledWith("orchestrator");

    const trigger = document.getElementById("composer-model") as HTMLElement;
    await waitFor(() => expect(trigger).not.toHaveTextContent("Orchestrator"));
  });

  it("syncs the local mode when the teamMode prop changes", async () => {
    const props = {
      thread: threadFixture({ team_mode: "standard" }),
      descriptor: descriptor(),
      running: false,
      onSubmit: vi.fn(),
      workspace: workspaceFixture(),
      agentTeamAgents: agents,
      agentTeamPlaybooks: playbooks,
    };
    const { rerender } = render(<Composer {...props} teamMode="standard" />);
    const trigger = document.getElementById("composer-model") as HTMLElement;
    expect(trigger).not.toHaveTextContent("Orchestrator");

    rerender(<Composer {...props} teamMode="orchestrator" />);
    await waitFor(() => expect(trigger).toHaveTextContent("Orchestrator"));
  });
});

describe("Orchestrator message routing in useProjectActions", () => {
  function draft(overrides: Partial<ComposerDraft> = {}): ComposerDraft {
    return {
      text: "hello",
      provider: "claude",
      model: "claude-model-1",
      reasoningEffort: "high",
      interactionMode: "normal",
      permissionMode: "supervised",
      dispatchMode: "start_immediately",
      deliveryIntent: "auto",
      attachments: [],
      teamMode: "orchestrator",
      ...overrides,
    };
  }

  function setupActions(
    options: {
      selectedThread?: Thread;
      newThreadProjectTarget?: string | null;
    } = {},
  ) {
    const runCommand = vi.fn(async (command: Record<string, unknown>) => {
      if (command.method === "thread_create") {
        return threadFixture({
          thread_id: "thread-new",
          team_mode: "standard",
        });
      }
      return { ok: true };
    });
    const queryClient = new TanStackQueryClient();
    const client = {
      hostId: "host-1",
      store: {
        getState: () => ({
          hosts: {
            "host-1": {
              agentTeamWorkers: {},
              threads: [],
            },
          },
        }),
        setThreads: vi.fn(),
      },
      http: {},
      submit: vi.fn(),
    };
    const input = {
      client,
      queryClient,
      noProjectKey: ["no-project"],
      resolvedComposerDefaults: {
        providerId: "claude",
        modelId: "claude-model-1",
        reasoningEffort: "high",
        permissionMode: "supervised",
      },
      newThreadProjectTarget: options.newThreadProjectTarget ?? null,
      selectedThread: options.selectedThread,
      projects: [],
      threadsByProject: {},
      turnsByThread: {},
      selectThread: vi.fn(),
      revealProject: vi.fn(),
      runCommand,
      setAtHome: vi.fn(),
      setNewThreadProjectId: vi.fn(),
      setExplicitProjectId: vi.fn(),
      setExplicitThreadId: vi.fn(),
      setCommandError: vi.fn(),
      setNewProjectOpen: vi.fn(),
    } as unknown as Parameters<typeof useProjectActions>[0];
    const { result } = renderHook(() => useProjectActions(input));
    return { result, runCommand };
  }

  it("promotes with null posture and submits the first orchestrator message with null posture", async () => {
    const selected = setupActions({
      selectedThread: threadFixture({ team_mode: "standard" }),
    });
    await act(async () => {
      expect(await selected.result.current.submitMessage(draft())).toBe(true);
    });
    expect(selected.runCommand).toHaveBeenNthCalledWith(1, {
      method: "thread_promote_to_orchestrator",
      thread_id: "thread-1",
      provider: null,
      model: null,
      reasoning_effort: null,
      message: null,
      start_workflow: false,
    });
    expect(selected.runCommand).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({
        method: "message_submit",
        thread_id: "thread-1",
        provider: null,
        model: null,
        reasoning_effort: null,
      }),
    );

    const alreadyOrchestrator = setupActions({
      selectedThread: threadFixture({ team_mode: "orchestrator" }),
    });
    await act(async () => {
      expect(
        await alreadyOrchestrator.result.current.submitMessage(
          draft({ teamMode: undefined }),
        ),
      ).toBe(true);
    });
    expect(alreadyOrchestrator.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "message_submit",
        thread_id: "thread-1",
        provider: null,
        model: null,
        reasoning_effort: null,
      }),
    );
    expect(alreadyOrchestrator.runCommand).not.toHaveBeenCalledWith(
      expect.objectContaining({ method: "thread_promote_to_orchestrator" }),
    );
  });

  it("creates a draft thread normally, promotes with null posture and submits null posture", async () => {
    const fresh = setupActions({
      newThreadProjectTarget: "proj-1",
    });
    await act(async () => {
      expect(
        await fresh.result.current.startThreadFromDraft("proj-1", draft()),
      ).toBe(true);
    });
    expect(fresh.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "thread_create",
        provider: "claude",
        model: "claude-model-1",
        reasoning_effort: "high",
      }),
    );
    expect(fresh.runCommand).toHaveBeenCalledWith({
      method: "thread_promote_to_orchestrator",
      thread_id: "thread-new",
      provider: null,
      model: null,
      reasoning_effort: null,
      message: null,
      start_workflow: false,
    });
    expect(fresh.runCommand).toHaveBeenCalledWith(
      expect.objectContaining({
        method: "message_submit",
        thread_id: "thread-new",
        provider: null,
        model: null,
        reasoning_effort: null,
      }),
    );
  });
});
