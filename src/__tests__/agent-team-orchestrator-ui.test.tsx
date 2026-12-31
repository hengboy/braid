import type {
  AgentTeamPlaybookRun,
  AgentTeamPolicy,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerSummary,
  Thread,
  ThreadArtifact,
  Turn,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import {
  AgentTeamBatchCard,
  AgentTeamDeliveryCard,
  groupAgentTeamWorkers,
  leaderAutonomousEvents,
  mergedWriteDirectionCount,
} from "../features/thread/AgentTeamBatchCard";
import { AgentTeamWorkerPanel } from "../features/thread/AgentTeamWorkerPanel";
import { workerProgressPercent } from "../features/thread/AgentTeamWorkerRow";
import { PlaybookProgressBar } from "../features/thread/PlaybookProgressBar";
import {
  playbookAdvanceCommand,
  playbookSkipCommand,
} from "../features/thread/playbooks";
import { SessionContextPanel } from "../features/thread/SessionContextPanel";
import { ThreadRow } from "../features/thread/ThreadRow";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";
import { makeHostDescriptor } from "./host-fixtures";

const THREAD_ID = "thread-1";

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "impl-1",
    parent_thread_id: THREAD_ID,
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement UI panel",
    provider: "claude",
    provider_session_id: "session-1",
    model: "claude-sonnet-4.6",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: "braid/team-ui-panel",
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
    last_sequence: 0,
    created_at: 1_000,
    started_at: 1_000,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: "prun-1",
    ...overrides,
  };
}

function pendingDecision(
  overrides: Partial<AgentTeamWorkerDecision> = {},
): AgentTeamWorkerDecision {
  return {
    decision_id: "dec-1",
    worker_id: "worker-2",
    parent_thread_id: THREAD_ID,
    turn_ordinal: 1,
    question: "Switch mode in place or open a new thread?",
    options: ["Keep the timeline", "Ask before switching"],
    recommended_option: "Keep the timeline",
    impact: "interaction boundary",
    status: "pending",
    answer_text: null,
    answered_by: null,
    created_at: 2_000,
    resolved_at: null,
    ...overrides,
  };
}

function planRun(
  overrides: Partial<AgentTeamPlaybookRun> = {},
): AgentTeamPlaybookRun {
  return {
    playbook_run_id: "prun-1",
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
        plan_artifact_id: "plan-1",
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
            write_scope: [],
            verify_commands: [],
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

function mainTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: THREAD_ID,
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "claude",
    model: "claude-sonnet-4.5",
    reasoning_effort: "high",
    user_message: { text: "hello", attachments: [] },
    usage: null,
    error_code: null,
    error_message: null,
    wait: null,
    created_at: 1_000,
    started_at: 1_000,
    finished_at: 2_000,
    assistant_message: null,
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: [],
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function sidebarThread(overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: THREAD_ID,
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Agent Team refactor",
    status: "idle",
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet-4.6",
    reasoning_effort: "high",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1_000,
    ...overrides,
  };
}

describe("Agent Team orchestrator UI", () => {
  it("aggregates workers into one compact batch card with one row per direction", async () => {
    const user = userEvent.setup();
    const onOpenWorker = vi.fn();
    const uiPanel = worker({
      worker_id: "worker-1",
      direction: "ui-panel",
      stage_id: "implement",
      provider: "claude",
      title: "Implement UI panel",
      latest_progress: "Running pnpm test 72%",
      created_at: 1_000,
    });
    const authApi = worker({
      worker_id: "worker-2",
      short_id: "impl-2",
      direction: "auth-api",
      stage_id: "implement",
      provider: "codex",
      title: "Implement auth API",
      status: "waiting_decision",
      pending_decision: pendingDecision({ worker_id: "worker-2" }),
      latest_progress: null,
      created_at: 2_000,
    });
    const scout = worker({
      worker_id: "worker-3",
      short_id: "scout-1",
      agent_id: "scout",
      direction: "backend",
      stage_id: "research",
      provider: "opencode",
      title: "Research backend",
      status: "completed",
      created_at: 500,
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        agentTeamWorkers={[uiPanel, authApi, scout]}
        onOpenAgentTeamWorker={onOpenWorker}
      />,
    );
    const cards = screen.getAllByTestId("agent-team-batch-card");
    expect(cards).toHaveLength(2);
    const implementCard = cards.find(
      (card) => card.getAttribute("data-agent-team-batch") === "implement",
    ) as HTMLElement;
    expect(implementCard).toBeVisible();
    expect(implementCard).toHaveTextContent("Implement");
    expect(implementCard).toHaveTextContent("2 directions");
    const researchCard = cards.find(
      (card) => card.getAttribute("data-agent-team-batch") === "research",
    ) as HTMLElement;
    expect(researchCard).toHaveTextContent("Research");
    expect(researchCard).toHaveTextContent("1 direction");

    const uiRow = screen.getByTestId("agent-team-worker-worker-1");
    expect(within(uiRow).getByText("implementer/ui-panel")).toBeVisible();
    expect(within(uiRow).getByText("72%")).toBeVisible();
    expect(uiRow.querySelector("svg[data-agent-logo]")).not.toBeNull();
    expect(
      within(uiRow).getByRole("button", {
        name: /@implementer\/ui-panel.*Running/,
      }),
    ).toBeVisible();
    const authRow = screen.getByTestId("agent-team-worker-worker-2");
    expect(within(authRow).getByText("implementer/auth-api")).toBeVisible();
    expect(within(authRow).getByText("Waiting decision")).toBeVisible();
    expect(
      within(authRow).getByRole("button", {
        name: /@implementer\/auth-api.*Waiting decision/,
      }),
    ).toBeVisible();
    expect(
      within(researchCard).getByRole("button", {
        name: /@scout\/backend.*Completed/,
      }),
    ).toBeVisible();
    expect(authRow).toHaveTextContent(
      "Switch mode in place or open a new thread?",
    );

    await user.click(within(uiRow).getByText("implementer/ui-panel"));
    expect(onOpenWorker).toHaveBeenCalledWith("worker-1", "Implement UI panel");
    await user.click(
      within(authRow).getByTestId("agent-team-worker-open-worker-2"),
    );
    expect(onOpenWorker).toHaveBeenCalledWith("worker-2", "Implement auth API");
  });

  it("renders an escalated decision card and sends the selected option", async () => {
    const user = userEvent.setup();
    const onReplyDecision = vi.fn(async () => ({ ok: true }));
    const onOpenWorker = vi.fn();
    const decision = pendingDecision();
    const waiting = worker({
      worker_id: "worker-2",
      direction: "ui-panel",
      title: "Implement UI panel",
      status: "waiting_decision",
      pending_decision: decision,
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        agentTeamWorkers={[waiting]}
        onReplyWorkerDecision={onReplyDecision}
        onOpenAgentTeamWorker={onOpenWorker}
      />,
    );
    const card = screen.getByTestId("agent-team-decision-card");
    expect(card).toHaveTextContent("Needs your call");
    expect(card).toHaveTextContent("implementer/ui-panel");
    expect(card).toHaveTextContent(
      "Switch mode in place or open a new thread?",
    );
    const keepOption = within(card).getByRole("button", {
      name: /Keep the timeline/,
    });
    expect(keepOption).toHaveAttribute("aria-pressed", "true");
    expect(within(keepOption).getByText("Recommended")).toBeVisible();
    const askOption = within(card).getByRole("button", {
      name: "Ask before switching",
    });
    await user.click(askOption);
    expect(askOption).toHaveAttribute("aria-pressed", "true");
    await user.click(
      within(card).getByRole("button", {
        name: "Send decision & resume Worker",
      }),
    );
    await waitFor(() =>
      expect(onReplyDecision).toHaveBeenCalledWith({
        thread_id: THREAD_ID,
        worker_id: "worker-2",
        decision_id: "dec-1",
        text: "Ask before switching",
      }),
    );
    expect(
      await within(card).findByText(/Decision sent · @implementer\/ui-panel/),
    ).toBeVisible();
    expect(
      within(card).getByRole("button", {
        name: "Send decision & resume Worker",
      }),
    ).toBeDisabled();
    await user.click(
      within(card).getByRole("button", {
        name: "Open details to reply custom",
      }),
    );
    expect(onOpenWorker).toHaveBeenCalledWith("worker-2", "Implement UI panel");
  });

  it("renders the plan confirmation table and its advance and revision controls", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onRequestPlanRevision = vi.fn();
    const run = planRun();
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        playbookRuns={[run]}
        planArtifactName="plan.md"
        onRequestPlanRevision={onRequestPlanRevision}
        onCommand={onCommand}
      />,
    );
    const card = screen.getByTestId("agent-team-plan-card");
    expect(card).toHaveTextContent("Plan confirmation");
    expect(card).toHaveTextContent("2 directions");
    expect(card).toHaveTextContent("plan.md");
    const table = within(card).getByRole("table");
    expect(table).toHaveTextContent("Direction");
    expect(table).toHaveTextContent("Write scope");
    expect(table).toHaveTextContent("Verify commands");
    expect(table).toHaveTextContent("ui-panel");
    expect(table).toHaveTextContent("src/features/thread/**");
    expect(table).toHaveTextContent("pnpm test");
    const authRow = card.querySelector(
      '[data-agent-team-plan-row="auth-api"]',
    ) as HTMLElement;
    expect(authRow).toHaveTextContent("—");
    expect(card).toHaveTextContent("write_scope static check 0 conflicts");

    await user.click(
      within(card).getByRole("button", { name: "Confirm plan and run" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        playbookAdvanceCommand(THREAD_ID, "prun-1"),
      ),
    );
    await user.click(
      within(card).getByRole("button", { name: "Request revision" }),
    );
    expect(onRequestPlanRevision).toHaveBeenCalledWith(run);
    expect(onCommand).toHaveBeenCalledTimes(1);
    expect(onCommand).not.toHaveBeenCalledWith(
      playbookSkipCommand(THREAD_ID, "prun-1"),
    );
  });

  it("renders the plan document body above the direction table from the artifact reader", async () => {
    const user = userEvent.setup();
    const artifactPath = "/work/braid/docs/plan.md";
    const artifact: ThreadArtifact = {
      artifact_id: "plan-1",
      thread_id: THREAD_ID,
      path: artifactPath,
      title: "plan.md",
      kind: "plan",
      source: "main_session",
      source_worker_id: null,
      pinned: false,
      created_at: 1,
      updated_at: 2,
    };
    const onReadThreadArtifact = vi.fn(
      async () => "# Implementation Plan\n\nDetailed plan body for review.",
    );
    const onOpenFile = vi.fn();
    render(
      <ThreadWorkspace
        descriptor={makeHostDescriptor()}
        thread={sidebarThread()}
        turns={[mainTurn()]}
        queuedTurns={[]}
        approvals={[]}
        onComposerSubmit={vi.fn()}
        onCommand={vi.fn()}
        onGetBlob={vi.fn(async () => new Blob())}
        reviewOpen={false}
        onToggleReview={vi.fn()}
        playbookRuns={[planRun()]}
        threadArtifacts={[artifact]}
        onReadThreadArtifact={onReadThreadArtifact}
        onOpenFile={onOpenFile}
      />,
    );
    const card = await screen.findByTestId("agent-team-plan-card");
    const content = within(card).getByTestId("agent-team-plan-content");
    await waitFor(() =>
      expect(onReadThreadArtifact).toHaveBeenCalledWith(THREAD_ID, "plan-1"),
    );
    expect(
      await within(content).findByRole("heading", {
        name: "Implementation Plan",
      }),
    ).toBeVisible();
    expect(
      within(content).getByText("Detailed plan body for review."),
    ).toBeVisible();
    const table = within(card).getByRole("table");
    expect(table).toHaveTextContent("ui-panel");
    expect(
      content.compareDocumentPosition(table) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    await user.click(
      within(content).getByRole("button", { name: "Show full plan" }),
    );
    expect(
      within(content).getByRole("button", { name: "Collapse plan" }),
    ).toBeVisible();
    await user.click(
      within(content).getByRole("button", { name: "Open full artifact" }),
    );
    expect(onOpenFile).toHaveBeenCalledWith(artifactPath);
    expect(card).toHaveTextContent("plan.md");
  });

  it("disables plan confirmation until the plan artifact is bound", () => {
    const base = planRun();
    const unbound = planRun({
      stages: base.stages.map((stage) =>
        stage.stage_id === "plan_confirm"
          ? { ...stage, plan_artifact_id: null }
          : stage,
      ),
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        playbookRuns={[unbound]}
        onCommand={vi.fn()}
      />,
    );
    const card = screen.getByTestId("agent-team-plan-card");
    expect(card).toHaveTextContent("2 directions");
    expect(
      within(card).getByRole("button", { name: "Confirm plan and run" }),
    ).toBeDisabled();
    expect(
      within(card).getByRole("button", { name: "Request revision" }),
    ).toBeDisabled();
    expect(
      within(card).getByText(
        "Waiting for Orchestrator to submit a structured plan…",
      ),
    ).toBeVisible();
  });

  it("lists write_scope conflicts and reflects them in the plan footer", () => {
    const base = planRun();
    const conflicted = planRun({
      stages: base.stages.map((stage) =>
        stage.stage_id === "plan_confirm"
          ? {
              ...stage,
              plan_scope_conflicts: [
                "ui-panel ↔ auth-api: src/shared/**",
                "auth-api ↔ billing: src/api/**",
              ],
            }
          : stage,
      ),
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        playbookRuns={[conflicted]}
        onCommand={vi.fn()}
      />,
    );
    const card = screen.getByTestId("agent-team-plan-card");
    const alert = within(card).getByRole("alert");
    expect(alert).toHaveClass("text-warning");
    const items = Array.from(
      card.querySelectorAll("[data-agent-team-plan-conflict]"),
    );
    expect(items.map((item) => item.textContent)).toEqual([
      "ui-panel ↔ auth-api: src/shared/**",
      "auth-api ↔ billing: src/api/**",
    ]);
    expect(card).toHaveTextContent(
      "write_scope static check detected 2 conflicts",
    );
    expect(card).not.toHaveTextContent("static check 0 conflicts");
  });

  it("renders the single-row five-step stage rail with concurrency and rework meta", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onRequestPlanRevision = vi.fn();
    const run = planRun();
    const running = worker({ status: "running" });
    const queued = worker({ worker_id: "worker-3", status: "queued" });
    const waiting = worker({
      worker_id: "worker-2",
      status: "waiting_decision",
    });
    render(
      <PlaybookProgressBar
        runs={[run]}
        workers={[running, queued, waiting]}
        maxConcurrency={4}
        onRequestPlanRevision={onRequestPlanRevision}
        onCommand={onCommand}
      />,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    const stages = within(bar).getByRole("list", { name: "Playbook stages" });
    for (const title of [
      "Research",
      "Plan",
      "Implement",
      "Review",
      "Deliver",
    ]) {
      expect(within(stages).getByText(title)).toBeInTheDocument();
    }
    expect(within(bar).getByText("Parallel 1/4")).toBeVisible();
    expect(within(bar).getByText("Rework 1/2")).toBeVisible();
    await user.click(
      within(bar).getByRole("button", { name: "Confirm plan and run" }),
    );
    expect(onCommand).toHaveBeenCalledWith(
      playbookAdvanceCommand(THREAD_ID, "prun-1"),
    );
    await user.click(
      within(bar).getByRole("button", { name: "Request revision" }),
    );
    expect(onRequestPlanRevision).toHaveBeenCalledWith(run);
    expect(onCommand).not.toHaveBeenCalledWith(
      playbookSkipCommand(THREAD_ID, "prun-1"),
    );
  });

  it("dedupes leader autonomous logs by decision_id and prefers the leader reply", () => {
    const answered: AgentTeamWorkerEvent = {
      event_id: "event-answered",
      worker_id: "worker-1",
      parent_thread_id: THREAD_ID,
      kind: "decision_answered",
      summary: "Answer recorded",
      percent: null,
      payload: { answered_by: "leader", decision_id: "dec-9" },
      created_at: 1_000,
    };
    const reply: AgentTeamWorkerEvent = {
      event_id: "event-reply",
      worker_id: "worker-1",
      parent_thread_id: THREAD_ID,
      kind: "leader_reply",
      summary: "Use worker_nonce for shared MCP ownership",
      percent: null,
      payload: { decision_id: "dec-9" },
      created_at: 2_000,
    };
    const other: AgentTeamWorkerEvent = {
      event_id: "event-other",
      worker_id: "worker-2",
      parent_thread_id: THREAD_ID,
      kind: "leader_reply",
      summary: "Other decision",
      percent: null,
      payload: { decision_id: "dec-7" },
      created_at: 1_500,
    };
    const result = leaderAutonomousEvents({
      "worker-1": [reply, answered],
      "worker-2": [other],
    });
    expect(result.map((event) => event.event_id)).toEqual([
      "event-other",
      "event-reply",
    ]);
    expect(result[1]?.summary).toBe(
      "Use worker_nonce for shared MCP ownership",
    );
  });

  it("prefers structured worker progress percent over progress text", () => {
    expect(
      workerProgressPercent(
        worker({
          latest_progress: "Running pnpm test 20%",
          latest_progress_percent: 72,
        }),
      ),
    ).toBe(72);
    expect(
      workerProgressPercent(
        worker({
          latest_progress: "Running pnpm test 20%",
          latest_progress_percent: 0,
        }),
      ),
    ).toBe(0);
    expect(
      workerProgressPercent(
        worker({
          latest_progress: "Running pnpm test 20%",
          latest_progress_percent: null,
        }),
      ),
    ).toBe(20);
    expect(
      workerProgressPercent(
        worker({
          latest_progress: null,
          latest_progress_percent: 150,
        }),
      ),
    ).toBe(100);
  });

  it("renders worker progress events and submits a waiting-decision reply from the panel composer", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const events: AgentTeamWorkerEvent[] = [
      {
        event_id: "event-1",
        worker_id: "worker-2",
        parent_thread_id: THREAD_ID,
        kind: "progress",
        summary: "Running agent_team_runtime_tests",
        percent: 65,
        created_at: 1_000,
      },
      {
        event_id: "event-2",
        worker_id: "worker-2",
        parent_thread_id: THREAD_ID,
        kind: "decision_requested",
        summary: "Switch mode in place or open a new thread?",
        percent: null,
        created_at: 2_000,
      },
    ];
    const onLoadEvents = vi.fn(async () => ({ events, decisions: [] }));
    const waiting = worker({
      worker_id: "worker-2",
      direction: "ui-panel",
      status: "waiting_decision",
      pending_decision: pendingDecision(),
    });
    render(
      <AgentTeamWorkerPanel
        threadId={THREAD_ID}
        workerId="worker-2"
        worker={waiting}
        turns={[]}
        approvals={[]}
        onCommand={onCommand}
        onLoadEvents={onLoadEvents}
      />,
    );
    await waitFor(() =>
      expect(onLoadEvents).toHaveBeenCalledWith(THREAD_ID, "worker-2"),
    );
    const log = await screen.findByTestId("agent-worker-progress-log");
    expect(log).toHaveTextContent("Running agent_team_runtime_tests");
    expect(log).toHaveTextContent("65%");
    expect(log).toHaveTextContent("Decision requested");
    expect(screen.getByTestId("agent-team-worker-panel")).toHaveTextContent(
      "@implementer/ui-panel",
    );
    expect(
      screen.getByTestId("agent-worker-pending-decision"),
    ).toHaveTextContent("Switch mode in place or open a new thread?");
    expect(screen.queryByLabelText("Steer Agent Worker")).toBeNull();
    expect(screen.queryByLabelText("Follow up with Agent Worker")).toBeNull();
    const reply = screen.getByLabelText("Reply to worker decision");
    await user.type(reply, "Keep the timeline");
    await user.click(
      screen.getByRole("button", { name: "Send decision reply" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_reply_decision",
          thread_id: THREAD_ID,
          worker_id: "worker-2",
          decision_id: "dec-1",
          text: "Keep the timeline",
        }),
      ),
    );
    expect(reply).toHaveValue("");
  });

  it("groups context-panel workers by stage with a warning highlight and minimal sidebar statuses", async () => {
    const user = userEvent.setup();
    const onOpenWorker = vi.fn();
    const scout = worker({
      worker_id: "worker-scout",
      short_id: "scout-1",
      agent_id: "scout",
      direction: "backend",
      provider: "opencode",
      title: "Research backend",
      status: "completed",
    });
    const reviewer = worker({
      worker_id: "worker-review",
      short_id: "rev-1",
      agent_id: "reviewer",
      direction: "sql-migration",
      provider: "opencode",
      title: "Review migration",
      status: "completed",
      review_round: 1,
    });
    const waiting = worker({
      worker_id: "worker-ui",
      direction: "ui-panel",
      status: "waiting_decision",
      pending_decision: pendingDecision({ worker_id: "worker-ui" }),
      latest_progress: "Waiting on decision 65%",
    });
    const policy: AgentTeamPolicy = {
      max_concurrency: 4,
      auto_merge_if_clean: false,
      review_rounds_limit: 2,
    };
    const { unmount } = render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        agentTeamWorkers={[waiting, reviewer, scout]}
        agentTeamPolicy={policy}
        threadMode="orchestrator"
        onOpenAgentTeamWorker={onOpenWorker}
      />,
    );
    expect(
      screen.getByTestId("session-context-agent-team-slots"),
    ).toHaveTextContent("0/4");
    const waitingRow = document.querySelector(
      '[data-session-context-agent-worker="worker-ui"]',
    ) as HTMLElement;
    expect(waitingRow).not.toBeNull();
    expect(waitingRow.className).toContain("border-l-warning");
    expect(waitingRow).toHaveTextContent("implementer/ui-panel");
    expect(waitingRow).toHaveTextContent("Waiting decision");
    expect(waitingRow.querySelector("svg[data-agent-logo]")).not.toBeNull();
    expect(
      screen.getByRole("button", {
        name: /@implementer\/ui-panel.*Waiting decision/,
      }),
    ).toBe(waitingRow);
    const scoutRow = document.querySelector(
      '[data-session-context-agent-worker="worker-scout"]',
    ) as HTMLElement;
    expect(scoutRow).toHaveTextContent("scout/backend");
    expect(scoutRow).toHaveAttribute(
      "aria-label",
      "@scout/backend · Completed",
    );
    const reviewGroup = document.querySelector(
      '[data-session-context-agent-group="implement_review"]',
    ) as HTMLElement;
    expect(reviewGroup).toHaveTextContent("Implementation & review");
    expect(reviewGroup).toHaveTextContent("2");
    expect(reviewGroup).toHaveTextContent("reviewer/sql-migration");
    expect(reviewGroup).toHaveTextContent("R1/2");
    const researchGroup = document.querySelector(
      '[data-session-context-agent-group="research"]',
    ) as HTMLElement;
    expect(researchGroup).toHaveTextContent("Research");
    expect(researchGroup).toHaveTextContent("1 ✓");
    await user.click(waitingRow);
    expect(onOpenWorker).toHaveBeenCalledWith(
      "worker-ui",
      "Implement UI panel",
    );
    unmount();

    const onOpenRun = vi.fn();
    render(
      <ThreadRow
        thread={sidebarThread()}
        projectId="proj-1"
        projectName="Braid"
        projectPath="/work/braid"
        selected={false}
        nowMs={5_000}
        agentTeamWorkers={[
          waiting,
          worker({
            direction: "runtime-ipc",
            latest_progress: "72%",
            status: "running",
          }),
          reviewer,
        ]}
        onOpenAgentTeamRun={onOpenRun}
      />,
    );
    const sidebarWaiting = document.querySelector(
      '[data-agent-team-worker-id="worker-ui"]',
    ) as HTMLElement;
    expect(sidebarWaiting).toHaveTextContent("implementer/ui-panel");
    expect(sidebarWaiting).toHaveTextContent("Waiting decision");
    expect(sidebarWaiting).toHaveClass("text-warning");
    const sidebarRunning = document.querySelector(
      '[data-agent-team-worker-id="worker-1"]',
    ) as HTMLElement;
    expect(sidebarRunning).toHaveTextContent("implementer/runtime-ipc");
    expect(sidebarRunning).toHaveTextContent("72%");
    const sidebarReviewer = document.querySelector(
      '[data-agent-team-worker-id="worker-review"]',
    ) as HTMLElement;
    expect(sidebarReviewer).toHaveTextContent("reviewer/sql-migration");
    expect(sidebarReviewer).toHaveTextContent("R1/2");
    await user.click(sidebarWaiting);
    expect(onOpenRun).toHaveBeenCalledWith(
      THREAD_ID,
      "worker-ui",
      "Implement UI panel",
    );
  });

  it("renders the orchestrator handoff divider after the specified turn", () => {
    const turns = [
      mainTurn({ turn_id: "turn-1", ordinal: 1, created_at: 1_000 }),
      mainTurn({ turn_id: "turn-2", ordinal: 2, created_at: 2_000 }),
      mainTurn({ turn_id: "turn-3", ordinal: 3, created_at: 3_000 }),
    ];
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={turns}
        orchestratorHandoff={{ rounds: 4, afterTurnId: "turn-2" }}
      />,
    );
    const divider = screen.getByTestId("orchestrator-handoff-divider");
    expect(divider).toBeVisible();
    expect(divider).toHaveTextContent(
      "Switched to Orchestrator · kept 4 discussion rounds with structured handoff brief",
    );
    const turn1 = document.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const turn2 = document.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    const turn3 = document.querySelector(
      '[data-turn-id="turn-3"]',
    ) as HTMLElement;
    expect(
      turn2.compareDocumentPosition(divider) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      divider.compareDocumentPosition(turn3) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      turn1.compareDocumentPosition(divider) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("hides the worker relay action bar while the worker is active and shows it once completed", () => {
    const renderBatch = (status: AgentTeamWorkerSummary["status"]) =>
      render(
        <AgentTeamBatchCard
          batch={{
            id: "implement",
            title: "Implement",
            cumulativeCost: null,
            workers: [worker({ status })],
          }}
          onPrefillComposer={vi.fn()}
          onOpenDiff={vi.fn()}
          onOpenWorker={vi.fn()}
        />,
      );
    for (const status of ["queued", "preparing", "running"] as const) {
      const { unmount } = renderBatch(status);
      expect(screen.queryByTestId("agent-worker-relay")).toBeNull();
      unmount();
    }
    const { unmount } = renderBatch("completed");
    const relay = screen.getByTestId("agent-worker-relay");
    expect(relay).toBeVisible();
    expect(relay).toHaveTextContent("Dispatch @reviewer");
    unmount();
  });

  it("hides the orchestrator handoff divider without a matching persisted turn", () => {
    const { unmount } = render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[mainTurn()]}
        orchestratorHandoff={{ rounds: 4 }}
      />,
    );
    expect(screen.queryByTestId("orchestrator-handoff-divider")).toBeNull();
    unmount();
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[mainTurn()]}
        orchestratorHandoff={{ rounds: 4, afterTurnId: "turn-missing" }}
      />,
    );
    expect(screen.queryByTestId("orchestrator-handoff-divider")).toBeNull();
  });

  it("interleaves the plan card after research and before implement", () => {
    const base = planRun();
    const run = planRun({
      updated_at: 2_500,
      stages: base.stages.map((stage) =>
        stage.stage_id === "plan_confirm"
          ? { ...stage, started_at: null, completed_at: null }
          : stage,
      ),
    });
    const scout = worker({
      worker_id: "worker-s",
      short_id: "scout-1",
      agent_id: "scout",
      direction: "backend",
      stage_id: "research",
      status: "completed",
      created_at: 1_000,
      started_at: 1_000,
      finished_at: 1_500,
    });
    const implementer = worker({
      worker_id: "worker-i",
      short_id: "impl-1",
      agent_id: "implementer",
      direction: "ui-panel",
      stage_id: "implement",
      status: "running",
      created_at: 3_000,
      started_at: null,
      finished_at: null,
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[mainTurn({ turn_id: "turn-1", created_at: 2_000 })]}
        agentTeamWorkers={[scout, implementer]}
        playbookRuns={[run]}
      />,
    );
    const research = document.querySelector(
      '[data-agent-team-batch="research"]',
    ) as HTMLElement;
    const plan = screen.getByTestId("agent-team-plan-card");
    const turn = document.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const implement = document.querySelector(
      '[data-agent-team-batch="implement"]',
    ) as HTMLElement;
    const comesBefore = (first: HTMLElement, second: HTMLElement) =>
      expect(
        first.compareDocumentPosition(second) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    comesBefore(research, plan);
    comesBefore(plan, turn);
    comesBefore(turn, implement);
  });

  it("places an escalated decision card at its decision timestamp between turns", () => {
    const waiting = worker({
      worker_id: "worker-2",
      direction: "ui-panel",
      status: "waiting_decision",
      created_at: 2_000,
      started_at: 2_000,
      pending_decision: pendingDecision({ created_at: 2_500 }),
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[
          mainTurn({ turn_id: "turn-1", created_at: 1_000 }),
          mainTurn({ turn_id: "turn-2", ordinal: 2, created_at: 3_000 }),
        ]}
        agentTeamWorkers={[waiting]}
      />,
    );
    const card = screen.getByTestId("agent-team-decision-card");
    const turn1 = document.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const turn2 = document.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    expect(
      turn1.compareDocumentPosition(card) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      card.compareDocumentPosition(turn2) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("places the delivery card at its completion timestamp among history", () => {
    const implementer = worker({
      worker_id: "worker-1",
      direction: "runtime-ipc",
      stage_id: "implement",
      status: "completed",
      created_at: 1_000,
      started_at: 1_000,
      finished_at: 3_000,
      result_summary: "Merged runtime IPC changes.",
    });
    const completedRun = planRun({
      status: "completed",
      current_stage_index: 4,
      completed_at: 4_000,
      updated_at: 4_000,
      stages: [
        { stage_id: "research", status: "completed", worker_id: null },
        { stage_id: "plan_confirm", status: "completed", worker_id: null },
        { stage_id: "implement", status: "completed", worker_id: "worker-1" },
        { stage_id: "review", status: "completed", worker_id: null },
        { stage_id: "deliver", status: "completed", worker_id: null },
      ],
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[
          mainTurn({ turn_id: "turn-1", created_at: 2_000 }),
          mainTurn({ turn_id: "turn-2", ordinal: 2, created_at: 5_000 }),
        ]}
        agentTeamWorkers={[implementer]}
        playbookRuns={[completedRun]}
      />,
    );
    const batch = document.querySelector(
      '[data-agent-team-batch="implement"]',
    ) as HTMLElement;
    const turn1 = document.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const delivery = screen.getByTestId("agent-team-delivery-card");
    const turn2 = document.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    const comesBefore = (first: HTMLElement, second: HTMLElement) =>
      expect(
        first.compareDocumentPosition(second) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    comesBefore(batch, turn1);
    comesBefore(turn1, delivery);
    comesBefore(delivery, turn2);
  });

  it("renders leader autonomous replies as a single line and a final delivery card", () => {
    const event: AgentTeamWorkerEvent = {
      event_id: "event-reply",
      worker_id: "worker-1",
      parent_thread_id: THREAD_ID,
      kind: "leader_reply",
      summary: "Use worker_nonce for shared MCP ownership",
      percent: null,
      created_at: 1_000,
    };
    const implementer = worker({
      worker_id: "worker-1",
      direction: "runtime-ipc",
      status: "completed",
      result_summary: "Merged runtime IPC changes.",
      changed_files: [{ path: "src/runtime.ts", additions: 10, deletions: 2 }],
    });
    const completedRun = planRun({
      status: "completed",
      current_stage_index: 4,
      stages: [
        { stage_id: "research", status: "completed", worker_id: null },
        { stage_id: "plan_confirm", status: "completed", worker_id: null },
        { stage_id: "implement", status: "completed", worker_id: "worker-1" },
        { stage_id: "review", status: "completed", worker_id: null },
        { stage_id: "deliver", status: "completed", worker_id: null },
      ],
    });
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[]}
        agentTeamWorkers={[implementer]}
        workerEvents={{ "worker-1": [event] }}
        playbookRuns={[completedRun]}
      />,
    );
    const log = screen.getByTestId("agent-team-auto-log");
    expect(log).toHaveTextContent(
      "Orchestrator replied to @implementer/runtime-ipc: Use worker_nonce for shared MCP ownership",
    );
    const delivery = screen.getByTestId("agent-team-delivery-card");
    expect(delivery).toHaveTextContent("Final delivery");
    expect(delivery).toHaveTextContent("+10");
    expect(delivery).toHaveTextContent("-2");
  });

  it("counts only merged write directions in the delivery card subtitle", () => {
    const scout = worker({
      worker_id: "worker-scout",
      short_id: "scout-1",
      agent_id: "scout",
      direction: "research",
      permission_policy: "read_only",
      worktree_merge_state: "none",
      status: "completed",
    });
    const math = worker({
      worker_id: "worker-math",
      short_id: "impl-math",
      agent_id: "implementer",
      direction: "math",
      permission_policy: "isolated_write",
      worktree_merge_state: "merged",
      status: "completed",
    });
    const string = worker({
      worker_id: "worker-string",
      short_id: "impl-string",
      agent_id: "implementer",
      direction: "string",
      permission_policy: "isolated_write",
      worktree_merge_state: "merged",
      status: "completed",
    });
    const reviewerMath = worker({
      worker_id: "worker-review-math",
      short_id: "review-math",
      agent_id: "reviewer",
      direction: "math",
      permission_policy: "full_access",
      worktree_merge_state: "merged",
      status: "completed",
    });
    const reviewerString = worker({
      worker_id: "worker-review-string",
      short_id: "review-string",
      agent_id: "reviewer",
      direction: "string",
      permission_policy: "read_only",
      worktree_merge_state: "pending",
      status: "completed",
    });
    expect(
      mergedWriteDirectionCount([
        scout,
        math,
        string,
        reviewerMath,
        reviewerString,
      ]),
    ).toBe(2);
    const completedRun = planRun({
      status: "completed",
      current_stage_index: 4,
      stages: [
        {
          stage_id: "research",
          status: "completed",
          worker_id: "worker-scout",
        },
        { stage_id: "plan_confirm", status: "completed", worker_id: null },
        {
          stage_id: "implement",
          status: "completed",
          worker_id: "worker-math",
          worker_ids: ["worker-math", "worker-string"],
        },
        {
          stage_id: "review",
          status: "completed",
          worker_id: "worker-review-math",
          worker_ids: ["worker-review-math", "worker-review-string"],
        },
        { stage_id: "deliver", status: "completed", worker_id: null },
      ],
    });
    render(
      <AgentTeamDeliveryCard
        run={completedRun}
        workers={[scout, math, string, reviewerMath, reviewerString]}
      />,
    );
    const delivery = screen.getByTestId("agent-team-delivery-card");
    expect(delivery).toHaveTextContent(
      "Merged 2 directions and passed verification",
    );
    expect(delivery).not.toHaveTextContent("Merged 0 directions");
  });

  it("uses singular subtitle for exactly one merged write direction", () => {
    const merged = worker({
      worker_id: "worker-math",
      short_id: "impl-math",
      direction: "math",
      permission_policy: "isolated_write",
      worktree_merge_state: "merged",
      status: "completed",
    });
    render(
      <AgentTeamDeliveryCard
        run={planRun({ status: "completed" })}
        workers={[merged]}
      />,
    );
    expect(screen.getByTestId("agent-team-delivery-card")).toHaveTextContent(
      "Merged 1 direction and passed verification",
    );
  });

  it("groups direct delegations by created_at while playbook batches keep their stages and anchors", () => {
    const batches = groupAgentTeamWorkers(
      [
        worker({
          worker_id: "worker-d3",
          short_id: "d3",
          stage_id: undefined,
          playbook_run_id: null,
          created_at: 5_000,
        }),
        worker({
          worker_id: "worker-pb-2",
          short_id: "pb-2",
          stage_id: "implement",
          playbook_run_id: "prun-9",
          created_at: 2_000,
        }),
        worker({
          worker_id: "worker-d2",
          short_id: "d2",
          stage_id: undefined,
          playbook_run_id: null,
          created_at: 4_000,
        }),
        worker({
          worker_id: "worker-pb-run",
          short_id: "pb-run",
          stage_id: undefined,
          playbook_run_id: "prun-9",
          created_at: 3_000,
        }),
        worker({
          worker_id: "worker-d1",
          short_id: "d1",
          stage_id: undefined,
          playbook_run_id: null,
          created_at: 4_000,
        }),
        worker({
          worker_id: "worker-pb-1",
          short_id: "pb-1",
          stage_id: "implement",
          playbook_run_id: "prun-9",
          created_at: 1_000,
        }),
      ],
      undefined,
      (source) => source,
    );
    expect(batches.map((batch) => batch.id)).toEqual([
      "implement",
      "prun-9",
      "workers:4000",
      "workers:5000",
    ]);
    expect(batches[0]?.workers.map((entry) => entry.worker_id)).toEqual([
      "worker-pb-1",
      "worker-pb-2",
    ]);
    expect(batches[1]?.workers.map((entry) => entry.worker_id)).toEqual([
      "worker-pb-run",
    ]);
    expect(batches[2]?.title).toBe("Agent Workers");
    expect(batches[2]?.workers.map((entry) => entry.worker_id)).toEqual([
      "worker-d1",
      "worker-d2",
    ]);
    expect(batches[3]?.workers.map((entry) => entry.worker_id)).toEqual([
      "worker-d3",
    ]);
  });

  it("anchors each direct delegation batch at its own delegation turn", () => {
    render(
      <VirtualTimeline
        threadId={THREAD_ID}
        turns={[
          mainTurn({
            turn_id: "turn-1",
            origin: "delegation_record",
            created_at: 1_000,
            user_message: {
              text: "[Agent Team delegation] @implementer First task | @reviewer Second task",
              attachments: [],
            },
            assistant_message:
              "Delegated to Agent Worker(s):\n- @worker:a-1 First task (implementer)\n- @worker:b-2 Second task (reviewer)",
          }),
          mainTurn({
            turn_id: "turn-2",
            ordinal: 2,
            origin: "delegation_record",
            created_at: 5_000,
            user_message: {
              text: "[Agent Team delegation] @implementer Later task",
              attachments: [],
            },
            assistant_message:
              "Delegated to Agent Worker(s):\n- @worker:c-3 Later task (implementer)",
          }),
        ]}
        agentTeamWorkers={[
          worker({
            worker_id: "worker-a",
            short_id: "a-1",
            stage_id: undefined,
            playbook_run_id: null,
            created_at: 1_000,
          }),
          worker({
            worker_id: "worker-b",
            short_id: "b-2",
            stage_id: undefined,
            playbook_run_id: null,
            created_at: 1_000,
          }),
          worker({
            worker_id: "worker-c",
            short_id: "c-3",
            stage_id: undefined,
            playbook_run_id: null,
            created_at: 5_000,
          }),
        ]}
      />,
    );
    const firstCard = document.querySelector(
      '[data-agent-team-batch="workers:1000"]',
    ) as HTMLElement;
    const secondCard = document.querySelector(
      '[data-agent-team-batch="workers:5000"]',
    ) as HTMLElement;
    expect(firstCard).not.toBeNull();
    expect(secondCard).not.toBeNull();
    expect(firstCard).toHaveTextContent("2 directions");
    expect(secondCard).toHaveTextContent("1 direction");
    const turn1 = document.querySelector(
      '[data-turn-id="turn-1"]',
    ) as HTMLElement;
    const turn2 = document.querySelector(
      '[data-turn-id="turn-2"]',
    ) as HTMLElement;
    const comesBefore = (first: HTMLElement, second: HTMLElement) =>
      expect(
        first.compareDocumentPosition(second) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
    comesBefore(turn1, firstCard);
    comesBefore(firstCard, turn2);
    comesBefore(turn2, secondCard);
  });

  it("shows completed delivery subtitle without fabricated merged directions", () => {
    const scout = worker({
      worker_id: "worker-scout",
      short_id: "scout-1",
      agent_id: "scout",
      direction: "research",
      permission_policy: "read_only",
      worktree_merge_state: "none",
    });
    const pending = worker({
      worker_id: "worker-pending",
      short_id: "impl-pending",
      direction: "math",
      permission_policy: "isolated_write",
      worktree_merge_state: "pending",
    });
    render(
      <AgentTeamDeliveryCard
        run={planRun({ status: "completed" })}
        workers={[scout, pending]}
      />,
    );
    const delivery = screen.getByTestId("agent-team-delivery-card");
    expect(delivery).toHaveTextContent(
      "Completed delivery and passed verification",
    );
    expect(delivery).not.toHaveTextContent("Merged 0 directions");
  });
});
