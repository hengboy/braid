import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerListEventsParams,
  AgentTeamWorkerListEventsResult,
  AgentTeamWorkerSummary,
  Thread,
  Turn,
} from "@braid/protocol-ts";
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  asRecord,
  createFakeClient,
  dispatched,
  HOST_ID,
  thread as harnessThread,
  turn as harnessTurn,
  hostDescriptor,
  openThread,
  project,
  renderApp,
  seedThread,
  workspaceFixture,
} from "./support/app-flow-harness";

const THREAD_ID = "thread-1";
const HISTORICAL_TURN_ID = "turn-hist-2";
const WORKER_ID = "worker-1";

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
  agent("orchestrator", {
    provider: "codex",
    model: "codex-model-1",
    reasoning_effort: "high",
  }),
  agent("scout", {
    provider: "opencode",
    model: "opencode-model-1",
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
    playbook_id: "orchestrator-delivery",
    display_name: "Orchestrator Delivery",
    description: "Research, plan, implement, review and deliver.",
    builtin: true,
    stages: [
      {
        stage_id: "research",
        title: "Research",
        gate: "automatic",
        agent_id: "scout",
        expected_verdict: null,
      },
      {
        stage_id: "plan_confirm",
        title: "Plan",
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
      {
        stage_id: "review",
        title: "Review",
        gate: "automatic",
        agent_id: "reviewer",
        expected_verdict: null,
      },
      {
        stage_id: "deliver",
        title: "Deliver",
        gate: "automatic",
        agent_id: null,
        expected_verdict: null,
      },
    ],
  },
];

function historicalTurns(): Turn[] {
  return [
    harnessTurn({
      turn_id: "turn-hist-1",
      thread_id: THREAD_ID,
      ordinal: 1,
      status: "completed",
      provider: "claude",
      model: "claude-model-1",
      reasoning_effort: "high",
      user_message: { text: "Explain the auth flow", attachments: [] },
      assistant_message: "The auth flow resolves sessions through tokens.",
      created_at: 1_000,
      started_at: 1_000,
      finished_at: 1_500,
    }),
    harnessTurn({
      turn_id: HISTORICAL_TURN_ID,
      thread_id: THREAD_ID,
      ordinal: 2,
      status: "completed",
      provider: "claude",
      model: "claude-model-1",
      reasoning_effort: "high",
      user_message: { text: "Now outline the refactor", attachments: [] },
      assistant_message: "Split the refactor into a plan with two directions.",
      created_at: 2_000,
      started_at: 2_000,
      finished_at: 2_500,
    }),
  ];
}

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: WORKER_ID,
    short_id: "impl-1",
    parent_thread_id: THREAD_ID,
    parent_turn_id: HISTORICAL_TURN_ID,
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement UI panel",
    provider: "claude",
    provider_session_id: null,
    model: "claude-model-1",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/agent-team-worker-1",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement UI panel",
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
    last_sequence: 1,
    created_at: 1_000,
    started_at: 1_000,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: "prun-orch-1",
    direction: "ui-panel",
    stage_id: "implement",
    latest_progress: "Running pnpm test 40%",
    latest_progress_percent: 40,
    progress_updated_at: 1_200,
    ...overrides,
  };
}

function planRun(
  overrides: Partial<AgentTeamPlaybookRun> = {},
): AgentTeamPlaybookRun {
  return {
    playbook_run_id: "prun-orch-1",
    thread_id: THREAD_ID,
    playbook_id: "orchestrator-delivery",
    status: "waiting_gate",
    current_stage_index: 1,
    stages: [
      { stage_id: "research", status: "completed", worker_id: "worker-s" },
      {
        stage_id: "plan_confirm",
        status: "waiting_gate",
        worker_id: null,
        plan_artifact_id: "plan-art-1",
        plan_directions: [
          {
            direction: "ui-panel",
            goal: "Implement UI panel",
            write_scope: ["src/features/thread/**"],
            verify_commands: ["pnpm test"],
          },
          {
            direction: "auth-api",
            goal: "Implement auth API",
            write_scope: ["src/auth/**"],
            verify_commands: ["pnpm test src/auth"],
          },
        ],
        plan_scope_conflicts: [],
      },
      { stage_id: "implement", status: "pending", worker_id: null },
      { stage_id: "review", status: "pending", worker_id: null },
      { stage_id: "deliver", status: "pending", worker_id: null },
    ],
    review_round: 1,
    review_rounds_limit: 2,
    started_at: 1,
    updated_at: 5,
    completed_at: null,
    ...overrides,
  };
}

function eventEmitter(client: ReturnType<typeof createFakeClient>) {
  let seq = 100;
  return (event: unknown) => {
    act(() => {
      client.emit({
        seq: seq++,
        stream_id: HOST_ID,
        event: event as never,
      });
    });
  };
}

function installHarness() {
  const client = createFakeClient();
  const listAgentTeamAgents = vi.fn(async () => agents);
  const listAgentTeamPlaybooks = vi.fn(async () => playbooks);
  const listThreadArtifacts = vi.fn(async () => []);
  const initialEvent: AgentTeamWorkerEvent = {
    event_id: "event-progress-1",
    worker_id: WORKER_ID,
    parent_thread_id: THREAD_ID,
    kind: "progress",
    summary: "Running pnpm test",
    percent: 40,
    created_at: 1_200,
  };
  let events: AgentTeamWorkerEvent[] = [initialEvent];
  const agentTeamWorkerListEvents = vi.fn(
    async (
      _params: AgentTeamWorkerListEventsParams,
    ): Promise<AgentTeamWorkerListEventsResult> => ({
      events: [...events],
      decisions: [] as AgentTeamWorkerDecision[],
    }),
  );
  Object.assign(client.http, {
    listAgentTeamAgents,
    listAgentTeamPlaybooks,
    listThreadArtifacts,
  });
  Object.assign(client, { agentTeamWorkerListEvents });
  return {
    client,
    listAgentTeamAgents,
    agentTeamWorkerListEvents,
    setEvents(next: AgentTeamWorkerEvent[]) {
      events = next;
    },
  };
}

function seedOrchestratorThread(client: ReturnType<typeof createFakeClient>): {
  seeded: Thread;
  teamWorker: AgentTeamWorkerSummary;
} {
  const teamWorker = worker();
  const seeded = seedThread(
    client,
    {
      thread_id: THREAD_ID,
      title: "Auth refactor",
      provider: "claude",
      model: "claude-model-1",
      reasoning_effort: "high",
      team_mode: "standard",
    },
    {
      turns: historicalTurns(),
      agentTeamWorkers: [teamWorker],
    },
  );
  return { seeded, teamWorker };
}

async function renderAndOpenThread(
  client: ReturnType<typeof createFakeClient>,
): Promise<void> {
  client.store.setHostDescriptor(HOST_ID, hostDescriptor());
  client.http.listProjects.mockResolvedValue([project()]);
  client.http.listThreads.mockResolvedValue([
    harnessThread({
      thread_id: THREAD_ID,
      title: "Auth refactor",
      provider: "claude",
      model: "claude-model-1",
      reasoning_effort: "high",
      team_mode: "standard",
    }),
  ]);
  client.http.listWorkspaces.mockResolvedValue([workspaceFixture()]);
  renderApp(client);
  await openThread("Auth refactor");
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("Agent Team orchestrator App integration", () => {
  it("promotes a standard thread, surfaces the plan card, prefills plan revision, rolls back a rejected standard switch, and live-refreshes the fourth-column worker panel", async () => {
    const user = userEvent.setup();
    const { client, agentTeamWorkerListEvents, setEvents } = installHarness();
    const { seeded, teamWorker } = seedOrchestratorThread(client);
    await renderAndOpenThread(client);

    // 1. Mid-conversation switch to Orchestrator from the Composer picker.
    await user.click(screen.getByRole("button", { name: "Models" }));
    const agentRail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(agentRail).getByRole("option", {
        name: "Agent Team (Orchestrator)",
      }),
    );
    await waitFor(() =>
      expect(
        screen.getByTestId("agent-team-role-orchestrator"),
      ).toHaveTextContent("codex-model-1"),
    );
    await user.click(screen.getByRole("button", { name: "Enable mode" }));
    await waitFor(() =>
      expect(dispatched(client, "thread_promote_to_orchestrator")).toHaveLength(
        1,
      ),
    );
    const promote = dispatched(client, "thread_promote_to_orchestrator")[0];
    expect(promote).toMatchObject({
      method: "thread_promote_to_orchestrator",
      thread_id: THREAD_ID,
      provider: "codex",
      model: "codex-model-1",
      reasoning_effort: "high",
      message: null,
      start_workflow: true,
    });
    expect(promote.provider).not.toBe("claude");
    expect(promote.model).not.toBe("claude-model-1");

    const emit = eventEmitter(client);
    const orchestratorThread: Thread = {
      ...seeded,
      team_mode: "orchestrator",
      provider: "codex",
      model: "codex-model-1",
      reasoning_effort: "high",
      promoted_to_orchestrator_after_turn_id: HISTORICAL_TURN_ID,
      promoted_discussion_rounds: 1,
    };
    emit({ type: "thread_updated", thread: orchestratorThread });
    await waitFor(() =>
      expect(document.getElementById("composer-model")).toHaveTextContent(
        "Orchestrator",
      ),
    );
    const orchestratorTrigger = document.getElementById(
      "composer-model",
    ) as HTMLElement;
    expect(orchestratorTrigger).toHaveTextContent("codex-model-1");
    expect(orchestratorTrigger).not.toHaveTextContent("claude-model-1");

    // 2. Orchestrator delivery run parked at plan confirmation.
    const run = planRun();
    emit({ type: "agent_team_playbook_run_updated", run });

    const planCard = await screen.findByTestId("agent-team-plan-card");
    expect(planCard).toHaveTextContent("Plan confirmation");
    expect(planCard).toHaveTextContent("plan-art-1");
    const table = within(planCard).getByRole("table");
    expect(table).toHaveTextContent("Direction");
    expect(table).toHaveTextContent("Write scope");
    expect(table).toHaveTextContent("Verify commands");

    const uiRow = planCard.querySelector(
      '[data-agent-team-plan-row="ui-panel"]',
    ) as HTMLElement;
    expect(uiRow).not.toBeNull();
    expect(uiRow).toHaveTextContent("ui-panel");
    expect(uiRow).toHaveTextContent("src/features/thread/**");
    expect(uiRow).toHaveTextContent("pnpm test");

    const authRow = planCard.querySelector(
      '[data-agent-team-plan-row="auth-api"]',
    ) as HTMLElement;
    expect(authRow).not.toBeNull();
    expect(authRow).toHaveTextContent("auth-api");
    expect(authRow).toHaveTextContent("src/auth/**");
    expect(authRow).toHaveTextContent("pnpm test src/auth");

    const divider = await screen.findByTestId("orchestrator-handoff-divider");
    expect(divider).toHaveTextContent(/Switched to Orchestrator/);
    const historicalTurn = document.querySelector(
      `[data-turn-id="${HISTORICAL_TURN_ID}"]`,
    ) as HTMLElement;
    const earlierTurn = document.querySelector(
      '[data-turn-id="turn-hist-1"]',
    ) as HTMLElement;
    expect(historicalTurn).not.toBeNull();
    expect(earlierTurn).not.toBeNull();
    expect(
      earlierTurn.compareDocumentPosition(historicalTurn) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      historicalTurn.compareDocumentPosition(divider) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    // 3. Request revision prefills and focuses the composer without a skip advance.
    await user.click(
      within(planCard).getByRole("button", { name: "Request revision" }),
    );
    await waitFor(() =>
      expect(screen.getByLabelText("Message").textContent).toContain(
        "Please revise the current plan:",
      ),
    );
    await waitFor(() => expect(screen.getByLabelText("Message")).toHaveFocus());
    expect(dispatched(client, "agent_team_playbook_run_advance")).toHaveLength(
      0,
    );
    expect(
      dispatched(client, "agent_team_playbook_run_advance").some(
        (command) => command.note === "skip",
      ),
    ).toBe(false);

    // 4. Switching back to standard is rejected by the backend and rolls back.
    const originalSubmit = client.submit.getMockImplementation();
    if (!originalSubmit) {
      throw new Error("fake client submit has no implementation");
    }
    client.submit.mockImplementation(async (command: unknown) => {
      const record = asRecord(command);
      if (record?.method === "thread_set_team_mode") {
        return {
          command_id: String(record.command_id ?? "cmd-rejected"),
          status: "rejected",
          data: null,
          error: {
            code: "invalid_state",
            message:
              "a thread with an active Agent Team playbook run cannot switch to standard mode",
          },
        };
      }
      return originalSubmit(command);
    });

    await user.click(screen.getByRole("button", { name: "Models" }));
    const rejectRail = await screen.findByRole("listbox", { name: "Agents" });
    await user.click(
      within(rejectRail).getByRole("option", { name: "Claude" }),
    );
    const modelList = await screen.findByRole("listbox", { name: "Models" });
    await user.click(
      within(modelList).getByRole("option", { name: /claude model/i }),
    );
    await waitFor(() =>
      expect(dispatched(client, "thread_set_team_mode")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_set_team_mode")[0]).toMatchObject({
      method: "thread_set_team_mode",
      thread_id: THREAD_ID,
      mode: "standard",
    });
    await waitFor(() =>
      expect(document.getElementById("composer-model")).toHaveTextContent(
        "Orchestrator",
      ),
    );
    const rolledBackTrigger = document.getElementById(
      "composer-model",
    ) as HTMLElement;
    expect(rolledBackTrigger).toHaveTextContent("codex-model-1");
    expect(rolledBackTrigger).not.toHaveTextContent("claude-model-1");
    expect(rolledBackTrigger).not.toHaveTextContent("claude model");

    await user.keyboard("{Escape}");
    await user.click(screen.getByRole("button", { name: "Models" }));
    expect(await screen.findByTestId("agent-team-mode-tag")).toHaveTextContent(
      "Current mode",
    );
    expect(screen.getByRole("button", { name: "✓ In use" })).toBeDisabled();
    await user.keyboard("{Escape}");

    // 5. Fourth-column worker panel loads events and refreshes on progress updates.
    const workerRow = await screen.findByTestId(
      `agent-team-worker-${WORKER_ID}`,
    );
    await user.click(
      within(workerRow).getByTestId(`agent-team-worker-open-${WORKER_ID}`),
    );
    const workerPanel = await screen.findByTestId("agent-team-worker-panel");
    expect(workerPanel).toBeVisible();
    await waitFor(() =>
      expect(screen.getByTestId("agent-worker-progress-log")).toHaveTextContent(
        "Running pnpm test",
      ),
    );
    const progressLog = screen.getByTestId("agent-worker-progress-log");
    expect(progressLog).toHaveTextContent("40%");

    const workerPanelLoads = () =>
      agentTeamWorkerListEvents.mock.calls.filter(
        ([params]) =>
          params.thread_id === THREAD_ID && params.worker_id === WORKER_ID,
      ).length;
    await waitFor(() => expect(workerPanelLoads()).toBeGreaterThanOrEqual(1));
    const loadsBeforeRefresh = workerPanelLoads();

    setEvents([
      {
        event_id: "event-progress-1",
        worker_id: WORKER_ID,
        parent_thread_id: THREAD_ID,
        kind: "progress",
        summary: "Running pnpm test",
        percent: 40,
        created_at: 1_200,
      },
      {
        event_id: "event-progress-2",
        worker_id: WORKER_ID,
        parent_thread_id: THREAD_ID,
        kind: "progress",
        summary: "Running vitest run",
        percent: 75,
        created_at: 2_200,
      },
    ]);
    emit({
      type: "agent_team_worker_updated",
      worker: {
        ...teamWorker,
        progress_updated_at: 2_200,
        latest_progress: "Running vitest run 75%",
        latest_progress_percent: 75,
      },
    });
    await waitFor(() =>
      expect(workerPanelLoads()).toBeGreaterThan(loadsBeforeRefresh),
    );
    await waitFor(() =>
      expect(screen.getByTestId("agent-worker-progress-log")).toHaveTextContent(
        "Running vitest run",
      ),
    );
    const refreshedLog = screen.getByTestId("agent-worker-progress-log");
    expect(refreshedLog).toHaveTextContent("75%");
    expect(refreshedLog).toHaveTextContent("Running pnpm test");
    expect(agentTeamWorkerListEvents).toHaveBeenCalled();
  });
});
