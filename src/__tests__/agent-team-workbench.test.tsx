import type {
  AgentTeamPolicy,
  AgentTeamWorkerSummary,
  Approval,
  SubagentSummary,
  ThreadArtifact,
  ToolCallProgress,
  Turn,
  TurnUsage,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "@/lib/i18n";
import type { ReviewClient } from "../features/review/DiffViewer";
import { agentTeamWorkerTabId, upsertTab } from "../features/review/tabs";
import { WorkbenchPanel } from "../features/review/WorkbenchPanel";
import { AgentTeamWorkerRow } from "../features/thread/AgentTeamWorkerRow";
import {
  shortIdFromWorkerId,
  workerIdForShortId,
  workerShortId,
} from "../features/thread/agent-team-runs";
import { SessionContextPanel } from "../features/thread/SessionContextPanel";
import { VirtualTimeline } from "../features/thread/VirtualTimeline";

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "impl-2",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement cursor export",
    provider: "claude",
    provider_session_id: "session-1",
    model: "claude-sonnet-4.6",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-child",
    worktree_branch: "braid/agent-team-w2",
    worktree_merge_state: "pending",
    merge_conflict: null,
    task_packet: {
      goal: "Implement cursor streaming export",
      read_scope: ["src/export"],
      write_scope: ["src/export/**"],
      anchor_refs: [],
      verify_commands: ["cargo test -p order-export"],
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
      input_tokens: 1200,
      output_tokens: 600,
      total_tokens: 1800,
      cost_usd: 0.31,
    },
    changed_files: [
      { path: "src/export/order_query.rs", additions: 96, deletions: 28 },
      { path: "src/export/csv_stream.rs", additions: 74, deletions: 6 },
    ],
    verification_results: [
      {
        command: "cargo test -p order-export",
        exit_code: 0,
        passed: true,
        timed_out: false,
        duration_ms: 3400,
        output_preview: "ok",
        log_blob_sha256: null,
      },
    ],
    routing_note: "Switched to Codex / gpt-5.4 to avoid Claude upstream.",
    review_round: 1,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 2,
    last_sequence: 0,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_010_000,
    finished_at: 1_700_000_112_000,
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
    total_usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 18400,
      cost_usd: 0.012,
    },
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
    isolation_mode: "shared_read",
    permission_policy: "read_only",
    worktree_branch: null,
    worktree_merge_state: "none",
    provider: "codex",
    model: "gpt-5.4",
    verdict: "changes_requested",
    changed_files: [],
    total_usage: {
      input_tokens: 2000,
      output_tokens: 800,
      total_tokens: 28100,
      cost_usd: 0.14,
    },
    task_packet: {
      ...worker().task_packet,
      goal: "Review @worker:impl-2",
      workspace_from_worker_id: "worker-1",
      upstream_worker_ids: ["worker-1"],
    },
    ...overrides,
  });
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-worker-1",
    thread_id: "thread-1",
    turn_id: "turn-1",
    subagent_id: null,
    agent_team_worker_id: "worker-1",
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "run_command",
      command: "cargo test -p order-export",
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1_000,
    resolved_at: null,
    ...overrides,
  };
}

function usage(totalTokens: number, cost: number | null): TurnUsage {
  return {
    input_tokens: totalTokens / 2,
    output_tokens: totalTokens / 2,
    total_tokens: totalTokens,
    cost_usd: cost,
  };
}

function mainTurn(overrides: Partial<Turn> = {}): Turn {
  return {
    turn_id: "turn-1",
    thread_id: "thread-1",
    ordinal: 1,
    status: "completed",
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "claude",
    model: "claude-sonnet-4.6",
    reasoning_effort: null,
    user_message: { text: "hello", attachments: [] },
    usage: usage(1000, 0.1),
    error_code: null,
    error_message: null,
    wait: null,
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_001_000,
    finished_at: 1_700_000_011_000,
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

function subagent(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: null,
    provider: "codex",
    model: "gpt-5",
    title: "Native child audit",
    status: "running",
    progress: "Reading files",
    result_preview: null,
    error_code: null,
    started_at: 1_000,
    finished_at: null,
    capabilities: {
      native_child_events: true,
      steer: false,
      cancel: false,
      child_approval: false,
      session_fork: false,
    },
    item_count: 0,
    last_sequence: 0,
    isolated_browser_only: false,
    ...overrides,
  };
}

const policy: AgentTeamPolicy = {
  max_concurrency: 3,
  auto_merge_if_clean: false,
  review_rounds_limit: 2,
};

describe("AgentTeamWorkerRow card and relay actions", () => {
  it("defaults to collapsed, showing title and goal before revealing details", async () => {
    const user = userEvent.setup();
    render(<AgentTeamWorkerRow worker={worker()} />);
    const card = screen.getByTestId("agent-team-worker-worker-1");
    expect(
      card.querySelector("[data-agent-team-worker-title]"),
    ).toHaveTextContent("Implement cursor export");
    const goal = card.querySelector(
      "[data-agent-team-worker-goal]",
    ) as HTMLElement;
    expect(goal).toHaveTextContent("Implement cursor streaming export");
    expect(goal).toHaveAttribute("title", "Implement cursor streaming export");
    expect(card).not.toHaveTextContent("Implemented cursor export.");
    expect(card.querySelector("[data-agent-team-worker-result]")).toBeNull();
    expect(screen.queryByTestId("agent-worker-changed-files")).toBeNull();
    expect(screen.queryByTestId("agent-worker-verification")).toBeNull();
    expect(screen.queryByTestId("agent-worker-routing-note")).toBeNull();
    expect(
      screen.getByRole("button", { name: "Expand Agent Worker details" }),
    ).toHaveAttribute("aria-expanded", "false");

    await user.click(
      screen.getByRole("button", { name: "Expand Agent Worker details" }),
    );

    expect(card).toHaveTextContent("Implemented cursor export.");
    expect(
      await screen.findByTestId("agent-worker-changed-files"),
    ).toBeVisible();
    expect(screen.getByTestId("agent-worker-verification")).toBeVisible();
    expect(card).toHaveTextContent("src/export/order_query.rs");
  });

  it("renders changed files, verification gate, routing note and usage", async () => {
    const user = userEvent.setup();
    render(<AgentTeamWorkerRow worker={worker()} />);
    await user.click(
      screen.getByRole("button", { name: "Expand Agent Worker details" }),
    );
    const card = screen.getByTestId("agent-team-worker-worker-1");
    expect(card).toHaveTextContent("Implemented cursor export.");
    expect(card).toHaveTextContent("src/export/order_query.rs");
    expect(card).toHaveTextContent("+170");
    expect(card).toHaveTextContent("-34");
    expect(screen.getByTestId("agent-worker-verification")).toHaveTextContent(
      "Verification Gate passed",
    );
    expect(screen.getByTestId("agent-worker-verification")).toHaveTextContent(
      "cargo test -p order-export",
    );
    expect(screen.getByTestId("agent-worker-routing-note")).toHaveTextContent(
      "Switched to Codex / gpt-5.4",
    );
    expect(card).toHaveTextContent("1.8k tok");
    expect(card).toHaveTextContent("$0.31");
  });

  it("derives distinct short ids from same-prefix UUIDv7 worker ids", () => {
    const firstId = "0195f8c2-1234-7000-8000-00000000a1b2";
    const secondId = "0195f8c2-1234-7000-8000-00000000c3d4";
    expect(shortIdFromWorkerId(firstId)).toBe("0000a1b2");
    expect(shortIdFromWorkerId(secondId)).toBe("0000c3d4");
    expect(shortIdFromWorkerId(firstId)).not.toBe(
      shortIdFromWorkerId(secondId),
    );
    expect(shortIdFromWorkerId(firstId)).toHaveLength(8);
    expect(shortIdFromWorkerId("0195F8C2-1234-7000-8000-00000000ABCD")).toBe(
      "0000abcd",
    );

    const first = worker({ worker_id: firstId, short_id: "" });
    const second = worker({ worker_id: secondId, short_id: "" });
    expect(workerShortId(first)).toBe("0000a1b2");
    expect(workerShortId(second)).toBe("0000c3d4");
    expect(workerShortId(first)).not.toBe(workerShortId(second));
    expect(workerIdForShortId("0000c3d4", [first, second])).toBe(secondId);
  });

  it("renders worker result_summary Markdown as semantic HTML", async () => {
    const user = userEvent.setup();
    const markdown = [
      "## Delivery summary",
      "",
      "Use **verified output** in the report.",
      "",
      "| Item | Value |",
      "| --- | --- |",
      "| checks | 2 |",
      "",
      "```ts",
      "const answer = 42;",
      "```",
    ].join("\n");
    const { container } = render(
      <AgentTeamWorkerRow worker={worker({ result_summary: markdown })} />,
    );
    await user.click(
      screen.getByRole("button", { name: "Expand Agent Worker details" }),
    );
    const result = container.querySelector(
      "[data-agent-team-worker-result]",
    ) as HTMLElement | null;
    expect(result).not.toBeNull();
    expect(
      within(result as HTMLElement).getByRole("heading", {
        name: "Delivery summary",
        level: 2,
      }),
    ).toBeVisible();
    expect(
      within(result as HTMLElement).getByText("verified output").tagName,
    ).toBe("STRONG");
    expect(
      within(result as HTMLElement).getByRole("table"),
    ).toBeInTheDocument();
    expect(result?.querySelector("pre code")?.textContent).toContain(
      "const answer = 42;",
    );
    expect(result?.textContent).not.toContain("## Delivery summary");
    expect(result?.textContent).not.toContain("**verified output**");
  });

  it("offers implementer relay actions: dispatch reviewer, view diff and merge", async () => {
    const user = userEvent.setup();
    const onPrefillComposer = vi.fn();
    const onOpenDiff = vi.fn();
    const onCommand = vi.fn(async () => ({ ok: true }));
    render(
      <AgentTeamWorkerRow
        worker={worker()}
        onPrefillComposer={onPrefillComposer}
        onOpenDiff={onOpenDiff}
        onCommand={onCommand}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: "Dispatch @reviewer" }),
    );
    expect(onPrefillComposer).toHaveBeenCalledWith({
      agentId: "reviewer",
      workerShortId: "impl-2",
      text: expect.stringContaining("@worker:impl-2"),
    });
    await user.click(screen.getByRole("button", { name: "View diff" }));
    expect(onOpenDiff).toHaveBeenCalledWith(
      "worker-1",
      "Implement cursor export",
    );
    await user.click(
      screen.getByRole("button", { name: "Merge to workspace" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "agent_team_worktree_merge",
        thread_id: "thread-1",
        worker_id: "worker-1",
      }),
    );
  });

  it("offers scout Pin and Dispatch @implementer relay actions", async () => {
    const user = userEvent.setup();
    const onSetArtifactPinned = vi.fn();
    const onPrefillComposer = vi.fn();
    const scoutArtifact = {
      path: "/work/docs/scout-report-w1.md",
      updatedAt: 100,
      title: "Scout report",
      kind: "report" as const,
      pinned: false,
    };
    const { rerender } = render(
      <AgentTeamWorkerRow
        worker={scoutWorker()}
        artifact={scoutArtifact}
        onSetArtifactPinned={onSetArtifactPinned}
        onPrefillComposer={onPrefillComposer}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Pin" }));
    expect(onSetArtifactPinned).toHaveBeenCalledWith(scoutArtifact, true);
    await user.click(
      screen.getByRole("button", { name: "Dispatch @implementer" }),
    );
    expect(onPrefillComposer).toHaveBeenCalledWith({
      agentId: "implementer",
      text: expect.stringContaining("@worker:scout-1"),
    });
    rerender(
      <AgentTeamWorkerRow
        worker={scoutWorker()}
        artifact={{ ...scoutArtifact, pinned: true }}
        onSetArtifactPinned={onSetArtifactPinned}
        onPrefillComposer={onPrefillComposer}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Pinned" }));
    expect(onSetArtifactPinned).toHaveBeenLastCalledWith(
      { ...scoutArtifact, pinned: true },
      false,
    );
  });

  it("sends reviewer changes_requested back to the original implementer worker", async () => {
    const user = userEvent.setup();
    const onPrefillComposer = vi.fn();
    const implementer = worker();
    render(
      <AgentTeamWorkerRow
        worker={reviewerWorker()}
        relatedWorkers={[implementer, reviewerWorker()]}
        onPrefillComposer={onPrefillComposer}
      />,
    );
    await user.click(
      screen.getByRole("button", {
        name: "Send back to @implementer (#Wimpl-2)",
      }),
    );
    expect(onPrefillComposer).toHaveBeenCalledWith({
      workerShortId: "impl-2",
      text: expect.stringContaining("@worker:rev-3"),
    });
  });

  it("merges the reviewed implementer worktree when a reviewer is approved", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const implementer = worker();
    render(
      <AgentTeamWorkerRow
        worker={reviewerWorker({ verdict: "approved" })}
        relatedWorkers={[implementer]}
        onCommand={onCommand}
      />,
    );
    await user.click(
      screen.getByRole("button", { name: "Merge to workspace" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "agent_team_worktree_merge",
        thread_id: "thread-1",
        worker_id: "worker-1",
      }),
    );
  });

  it("enables relay actions as a core Agent Team feature", () => {
    render(
      <AgentTeamWorkerRow
        worker={worker()}
        onPrefillComposer={vi.fn()}
        onOpenDiff={vi.fn()}
        onCommand={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("button", { name: "Dispatch @reviewer" }),
    ).toBeEnabled();
    expect(screen.getByRole("button", { name: "View diff" })).toBeEnabled();
    expect(
      screen.getByRole("button", { name: "Merge to workspace" }),
    ).toBeEnabled();
    expect(screen.getByTestId("agent-worker-relay")).toHaveTextContent(
      "One-click relay",
    );
  });

  it("renders pending worker approvals with respond controls", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    render(
      <AgentTeamWorkerRow
        worker={worker()}
        approvals={[approval()]}
        onCommand={onCommand}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "approval_respond",
          approval_id: "approval-worker-1",
        }),
      ),
    );
  });
});

describe("SessionContextPanel Agent Workers split", () => {
  it("shows concurrency slots, conversation-wide cost breakdown and worker list", async () => {
    const user = userEvent.setup();
    const onOpenWorker = vi.fn();
    const running = worker({
      worker_id: "worker-run",
      short_id: "impl-2",
      status: "running",
      finished_at: null,
    });
    const partial = worker({
      worker_id: "worker-reviewer",
      short_id: "rev-3",
      agent_id: "reviewer",
      title: "Review cursor export",
      status: "completed",
      total_usage: usage(28100, null),
      changed_files: [],
      verification_results: [],
      routing_note: null,
    });
    render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        turns={[mainTurn()]}
        subagents={[]}
        onOpenSubagent={vi.fn()}
        agentTeamWorkers={[running, partial]}
        agentTeamPolicy={policy}
        onOpenAgentTeamWorker={onOpenWorker}
      />,
    );
    expect(screen.getByText("Agent Workers")).toBeVisible();
    expect(
      screen.getByTestId("session-context-agent-team-slots"),
    ).toHaveTextContent("1/3");
    expect(screen.getByTestId("session-context-cost-total")).toHaveTextContent(
      "$0.41 · 30.9k tok",
    );
    expect(
      screen.getByTestId("session-context-cost-partial"),
    ).toHaveTextContent("Partial cost");
    await user.click(screen.getByTestId("session-context-cost-rollup"));
    const breakdown = screen.getByTestId("session-context-cost-breakdown");
    expect(within(breakdown).getByText("Main Session")).toBeVisible();
    expect(
      breakdown.querySelector('[data-cost-item="main_session"]'),
    ).toHaveTextContent("$0.10 · 1k");
    expect(
      breakdown.querySelector('[data-cost-item="worker-reviewer"]'),
    ).toHaveTextContent("— · 28.1k · Partial");
    await user.click(panelWorkerButton("worker-run"));
    expect(onOpenWorker).toHaveBeenCalledWith(
      "worker-run",
      "Implement cursor export",
    );
    // Native subagents are not mixed into the Agent Workers section.
    expect(screen.queryByTestId("session-context-subagents")).toBeNull();
  });

  it("renders Native Subagents as an independent section", () => {
    render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        turns={[mainTurn()]}
        subagents={[subagent()]}
        onOpenSubagent={vi.fn()}
        agentTeamWorkers={[worker()]}
        agentTeamPolicy={policy}
      />,
    );
    const native = screen.getByTestId("session-context-subagents");
    expect(native).toHaveTextContent("Native Subagents");
    expect(native).toHaveTextContent("Native child audit");
    const workers = screen.getByTestId("session-context-agent-workers");
    expect(workers).not.toHaveTextContent("Native child audit");
  });

  it("keeps Agent Workers section as a core feature with interactive historical rows", () => {
    const onOpenWorker = vi.fn();
    const { rerender } = render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
      />,
    );
    expect(screen.getByTestId("session-context-agent-workers")).toBeVisible();
    expect(
      screen.getByTestId("session-context-agent-workers"),
    ).toHaveTextContent("No Agent Workers yet.");
    rerender(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        agentTeamWorkers={[worker()]}
        agentTeamPolicy={policy}
        onOpenAgentTeamWorker={onOpenWorker}
      />,
    );
    expect(screen.getByTestId("session-context-agent-workers")).toBeVisible();
    expect(
      screen.queryByTestId("session-context-agent-workers-readonly"),
    ).toBeNull();
    expect(
      screen.getByTestId("session-context-agent-team-slots"),
    ).toHaveTextContent("0/3");
  });

  it("shows only the single Artifacts section with badges and pin toggle", async () => {
    const user = userEvent.setup();
    const onOpenArtifact = vi.fn();
    const onSetArtifactPinned = vi.fn();
    const persistedArtifact: ThreadArtifact = {
      artifact_id: "plan-1",
      thread_id: "thread-1",
      path: ".ai-workflow/plans/feature/plan.md",
      title: "Feature plan",
      kind: "plan",
      source: "main_session",
      source_worker_id: null,
      pinned: false,
      created_at: 100,
      updated_at: 100,
    };
    render(
      <SessionContextPanel
        hostName="Local Host"
        hostStatus="connected"
        subagents={[]}
        onOpenSubagent={vi.fn()}
        artifacts={[
          {
            path: persistedArtifact.path,
            updatedAt: 100,
            id: "plan-1",
            title: "Feature plan",
            kind: "plan",
            source: "main_session",
            pinned: false,
            artifact: persistedArtifact,
          },
          {
            path: "/work/docs/scout-report-w1.md",
            updatedAt: 90,
            id: "derived:/work/docs/scout-report-w1.md",
            title: "scout-report-w1.md",
            kind: "report",
            source: "agent_worker",
            pinned: false,
          },
        ]}
        onOpenArtifact={onOpenArtifact}
        onSetArtifactPinned={onSetArtifactPinned}
      />,
    );
    expect(screen.getAllByTestId("session-context-artifacts")).toHaveLength(1);
    await user.click(screen.getByTestId("session-context-artifacts-toggle"));
    const planRow = document.querySelector(
      `[data-session-context-artifact="${persistedArtifact.path}"]`,
    ) as HTMLElement;
    expect(
      within(planRow).getByTestId("session-context-artifact-kind"),
    ).toHaveTextContent("Plan");
    const reportRow = document.querySelector(
      '[data-session-context-artifact="/work/docs/scout-report-w1.md"]',
    ) as HTMLElement;
    expect(
      within(reportRow).getByTestId("session-context-artifact-kind"),
    ).toHaveTextContent("Report");
    await user.click(planRow);
    expect(onOpenArtifact).toHaveBeenCalledWith(persistedArtifact.path);
    const pin = screen
      .getByTestId("session-context-artifacts")
      .querySelector(
        `[data-session-context-artifact-pin="${persistedArtifact.path}"]`,
      ) as HTMLElement;
    expect(pin).toHaveTextContent("Pin");
    await user.click(pin);
    expect(onSetArtifactPinned).toHaveBeenCalledWith(
      expect.objectContaining({ id: "plan-1", pinned: false }),
      true,
    );
  });
});

function panelWorkerButton(workerId: string): HTMLElement {
  const button = document.querySelector(
    `[data-session-context-agent-worker="${workerId}"]`,
  ) as HTMLElement | null;
  if (!button) {
    throw new Error(`worker row ${workerId} missing`);
  }
  return button;
}

describe("v5 worker workbench tabs", () => {
  const reviewClient = {
    hostId: "host-1",
    http: {},
  } as unknown as ReviewClient;

  it("deduplicates worker tabs by deterministic id", () => {
    const id = agentTeamWorkerTabId("thread-1", "worker-1");
    const first = upsertTab(
      { tabs: [], activeTabId: null },
      {
        id,
        kind: "agent_team_worker",
        threadId: "thread-1",
        workerId: "worker-1",
        title: "Implement cursor export",
      },
    );
    const second = upsertTab(first, {
      id,
      kind: "agent_team_worker",
      threadId: "thread-1",
      workerId: "worker-1",
      title: "Updated title",
    });
    expect(second.tabs).toHaveLength(1);
    expect(second.tabs[0]?.title).toBe("Updated title");
  });

  it("renders the worker conversation panel inside an agent_team_worker tab", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    render(
      <WorkbenchPanel
        open
        tabs={[
          {
            id: agentTeamWorkerTabId("thread-1", "worker-1"),
            kind: "agent_team_worker",
            threadId: "thread-1",
            workerId: "worker-1",
            title: "Implement cursor export",
          },
        ]}
        activeTabId={agentTeamWorkerTabId("thread-1", "worker-1")}
        client={reviewClient}
        onCommand={onCommand}
        onActivateTab={vi.fn()}
        onCloseTab={vi.fn()}
        resolveAgentTeamWorkerMeta={() => ({
          title: "Implement cursor export",
          provider: "claude",
          status: "completed",
        })}
        agentTeamWorkers={[worker()]}
        agentTeamWorkerTurns={{
          "worker-1": [
            {
              turn_id: "wt-1",
              worker_id: "worker-1",
              ordinal: 1,
              status: "completed",
              user_message: {
                text: "Implement cursor export",
                attachments: [],
              },
              items: [
                {
                  item_id: "a1",
                  ordinal: 1,
                  kind: "assistant_text",
                  segment_id: "a1",
                  text: "Worker panel answer here.",
                  created_at: 1_000,
                },
              ],
              tool_calls: [],
              usage: null,
              assistant_message: "Worker panel answer here.",
              reasoning_summary: null,
              error_code: null,
              error_message: null,
              auth_required: false,
              created_at: 1_000,
              started_at: 1_000,
              finished_at: 2_000,
            },
          ],
        }}
        agentTeamApprovals={[]}
        agentTeamPolicy={policy}
      />,
    );
    expect(screen.getByTestId("agent-team-worker-panel")).toBeVisible();
    expect(screen.getByText("Worker panel answer here.")).toBeVisible();
    expect(
      screen.getByRole("tab", { name: /Implement cursor export/ }),
    ).toBeVisible();
    expect(screen.getByLabelText("Follow up with Agent Worker")).toBeVisible();
    await user.type(
      screen.getByLabelText("Follow up with Agent Worker"),
      "More work",
    );
    await user.click(screen.getByRole("button", { name: "Send follow-up" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_followup",
          worker_id: "worker-1",
        }),
      ),
    );
  });

  it("keeps worker tabs interactive as a core feature", () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    render(
      <WorkbenchPanel
        open
        tabs={[
          {
            id: agentTeamWorkerTabId("thread-1", "worker-1"),
            kind: "agent_team_worker",
            threadId: "thread-1",
            workerId: "worker-1",
            title: "Implement cursor export",
          },
        ]}
        activeTabId={agentTeamWorkerTabId("thread-1", "worker-1")}
        client={reviewClient}
        onCommand={onCommand}
        agentTeamWorkers={[worker()]}
      />,
    );
    expect(screen.queryByTestId("worker-readonly-notice")).toBeNull();
    expect(screen.getByLabelText("Follow up with Agent Worker")).toBeVisible();
    expect(screen.getByText("Implemented cursor export.")).toBeVisible();
  });

  it("loads, merges and discards a worker worktree diff in its tab", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const getAgentTeamWorkerDiff = vi.fn(async () => ({
      files: [{ path: "src/auth/fix.ts", additions: 2, deletions: 1 }],
      patches: [{ path: "src/auth/fix.ts", patch: "@@ -1 +1 @@\n-old\n+new" }],
      has_more: false,
    }));
    const diffClient = {
      hostId: "host-1",
      http: { getAgentTeamWorkerDiff },
    } as unknown as ReviewClient;
    render(
      <WorkbenchPanel
        open
        tabs={[
          {
            id: "agent_team_worker_diff:thread-1:worker-1",
            kind: "agent_team_worker_diff",
            threadId: "thread-1",
            workerId: "worker-1",
            title: "Implement cursor export",
          },
        ]}
        activeTabId="agent_team_worker_diff:thread-1:worker-1"
        client={diffClient}
        onCommand={onCommand}
      />,
    );
    expect(
      await screen.findByText("src/auth/fix.ts", { selector: "span" }),
    ).toBeVisible();
    expect(screen.getByText(/\+new/)).toBeVisible();
    expect(getAgentTeamWorkerDiff).toHaveBeenCalledWith("thread-1", "worker-1");
    await user.click(
      screen.getByRole("button", { name: "Confirm & Merge (with Checkpoint)" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worktree_merge",
          thread_id: "thread-1",
          worker_id: "worker-1",
        }),
      ),
    );
  });

  it("keeps worktree diff actions enabled after loading as a core feature", async () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    render(
      <WorkbenchPanel
        open
        tabs={[
          {
            id: "agent_team_worker_diff:thread-1:worker-1",
            kind: "agent_team_worker_diff",
            threadId: "thread-1",
            workerId: "worker-1",
            title: "Implement cursor export",
          },
        ]}
        activeTabId="agent_team_worker_diff:thread-1:worker-1"
        client={
          {
            hostId: "host-1",
            http: {
              getAgentTeamWorkerDiff: vi.fn(async () => ({
                files: [],
                patches: [],
                has_more: false,
              })),
            },
          } as unknown as ReviewClient
        }
        onCommand={onCommand}
      />,
    );
    expect(screen.queryByTestId("agent-team-diff-readonly")).toBeNull();
    await waitFor(() =>
      expect(
        screen.getByRole("button", {
          name: "Confirm & Merge (with Checkpoint)",
        }),
      ).toBeEnabled(),
    );
    expect(screen.getByRole("button", { name: "Discard" })).toBeEnabled();
  });
});

describe("VirtualTimeline wake source distinction", () => {
  it("renders a dedicated Agent Worker auto-feedback banner instead of background task copy", () => {
    render(
      <I18nProvider language="zh">
        <VirtualTimeline
          turns={[
            mainTurn({
              origin: "directed_wake",
              wake_source: "agent_team_feedback",
              user_message: { text: "", attachments: [] },
            }),
          ]}
        />
      </I18nProvider>,
    );
    const notice = document.querySelector(
      '[data-directed-wake="agent_team_feedback"]',
    );
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain(
      "Agent Worker 已完成 · 结果已自动回传主会话",
    );
    expect(notice?.textContent).not.toContain("后台任务");
    expect(notice?.getAttribute("role")).toBe("status");
    expect(notice?.className).toContain("text-muted-foreground");
    expect(notice?.className).not.toContain("bg-accent/10");
    expect(notice?.className).not.toContain("border-accent/40");
    const icon = notice?.querySelector("svg");
    expect(icon).not.toBeNull();
    expect(icon?.classList.contains("text-success")).toBe(true);
  });

  it("keeps the background-task wake copy for background_task wake turns", () => {
    render(
      <VirtualTimeline
        turns={[
          mainTurn({
            origin: "directed_wake",
            wake_source: "background_task",
            user_message: { text: "", attachments: [] },
          }),
        ]}
      />,
    );
    const notice = document.querySelector(
      '[data-directed-wake="true"][data-wake-source="background_task"]',
    );
    expect(notice).not.toBeNull();
    expect(notice?.textContent).toContain(
      "Background task finished · continued automatically",
    );
  });
});

describe("VirtualTimeline delegation record rendering", () => {
  it("formats multi-target delegation prompts and renders a structured receipt", async () => {
    const user = userEvent.setup();
    const onOpenWorker = vi.fn();
    render(
      <I18nProvider language="zh">
        <VirtualTimeline
          turns={[
            mainTurn({
              turn_id: "turn-delegation",
              origin: "delegation_record",
              user_message: {
                text: "[Agent Team delegation] @implementer Build capsule UI | @reviewer Audit the result",
                attachments: [],
              },
              assistant_message:
                "Delegated to Agent Worker(s):\n- @worker:impl-2 Build capsule UI (implementer)\n- @worker:rev-3 Audit the result (reviewer)\n- @worker:orphan-9 Orphan task (direct)",
            }),
          ]}
          agentTeamWorkers={[
            worker({
              worker_id: "worker-1",
              short_id: "impl-2",
              agent_id: "implementer",
              title: "Build capsule UI",
            }),
            reviewerWorker({
              worker_id: "worker-reviewer",
              short_id: "rev-3",
              agent_id: "reviewer",
              title: "Audit the result",
            }),
          ]}
          onOpenAgentTeamWorker={onOpenWorker}
        />
      </I18nProvider>,
    );
    const prompt = screen.getByTestId("delegation-record-prompt");
    expect(prompt).toHaveAttribute("data-message-author", "user");
    expect(prompt).toHaveTextContent("Agent Team 委派");
    expect(prompt).toHaveTextContent("@implementer");
    expect(prompt).toHaveTextContent("Build capsule UI");
    expect(prompt).toHaveTextContent("@reviewer");
    expect(prompt).toHaveTextContent("Audit the result");
    expect(prompt).not.toHaveTextContent("[Agent Team delegation]");
    expect(
      within(prompt).getByText("@implementer").parentElement?.className,
    ).toContain("rounded-full");
    expect(
      within(prompt).getByRole("button", { name: "复制你的消息" }),
    ).not.toBeNull();
    expect(prompt.querySelector("time")).not.toBeNull();

    const receipt = screen.getByTestId("delegation-record-receipt");
    expect(receipt).toHaveTextContent("已委派给 Agent Workers");
    expect(receipt).toHaveTextContent("@implementer");
    expect(receipt).toHaveTextContent("#impl-2");
    expect(receipt).toHaveTextContent("Build capsule UI");
    expect(receipt).toHaveTextContent("@reviewer");
    expect(receipt).toHaveTextContent("#rev-3");
    expect(receipt).toHaveTextContent("Audit the result");
    expect(receipt).not.toHaveTextContent("Delegated to Agent Worker(s)");
    expect(document.querySelector('[data-testid="turn-ttft"]')).toBeNull();
    expect(document.querySelector('[data-testid="turn-tps"]')).toBeNull();
    expect(
      screen.queryByRole("button", { name: "Save as Markdown file" }),
    ).toBeNull();
    expect(
      screen.getByTestId("delegation-receipt-worker-orphan-9").tagName,
    ).toBe("DIV");

    await user.click(screen.getByTestId("delegation-receipt-worker-impl-2"));
    expect(onOpenWorker).toHaveBeenCalledWith("worker-1", "Build capsule UI");
    await user.click(screen.getByTestId("delegation-receipt-worker-rev-3"));
    expect(onOpenWorker).toHaveBeenCalledWith(
      "worker-reviewer",
      "Audit the result",
    );
  });
});

// Keep ToolCallProgress in the type surface for file-change fixtures.
const _toolTypeCheck: ToolCallProgress | null = null;
void _toolTypeCheck;
