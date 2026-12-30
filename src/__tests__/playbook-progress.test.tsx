import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamWorkerSummary,
} from "@braid/protocol-ts";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "@/lib/i18n";
import { PlaybookProgressBar } from "../features/thread/PlaybookProgressBar";
import {
  activePlaybookRun,
  isPlaybookRunActive,
  playbookAdvanceCommand,
  playbookCancelCommand,
  playbookReviewBudgetExhausted,
  playbookSkipCommand,
  playbookStageTitle,
} from "../features/thread/playbooks";

const featureFlow: AgentTeamPlaybookDefinition = {
  playbook_id: "feature-flow",
  display_name: "Feature Flow",
  description: "Scout, confirm the plan, implement, review and merge.",
  builtin: true,
  stages: [
    {
      stage_id: "scout",
      title: "Scout",
      description: null,
      gate: "automatic",
      agent_id: "scout",
      expected_verdict: null,
    },
    {
      stage_id: "plan",
      title: "Confirm Plan",
      description: null,
      gate: "human_confirm",
      agent_id: null,
      expected_verdict: null,
    },
    {
      stage_id: "implement",
      title: "Implement",
      description: null,
      gate: "automatic",
      agent_id: "implementer",
      expected_verdict: null,
    },
  ],
};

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
        worker_id: "worker-1",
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

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-1",
    short_id: "impl-1",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "implementer",
    title: "Implement cursor export",
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet-4.6",
    reasoning_effort: "high",
    permission_policy: "isolated_write",
    isolation_mode: "isolated_worktree",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "Implement cursor export",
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
    started_at: 1,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: "prun-plan",
    ...overrides,
  };
}

function planGateRun(
  overrides: Partial<AgentTeamPlaybookRun> = {},
): AgentTeamPlaybookRun {
  return {
    playbook_run_id: "prun-plan",
    thread_id: "thread-1",
    playbook_id: "orchestrator-delivery",
    status: "waiting_gate",
    current_stage_index: 1,
    stages: [
      { stage_id: "research", status: "completed", worker_id: "worker-1" },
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
        ],
        plan_scope_conflicts: [],
      },
      { stage_id: "implement", status: "pending", worker_id: null },
      { stage_id: "review", status: "pending", worker_id: null },
      { stage_id: "deliver", status: "pending", worker_id: null },
    ],
    review_round: 0,
    review_rounds_limit: 2,
    started_at: 1,
    updated_at: 4,
    completed_at: null,
    ...overrides,
  };
}

function renderBar(ui: ReactElement, language: "en" | "zh" = "en") {
  return render(<I18nProvider language={language}>{ui}</I18nProvider>);
}

describe("PlaybookProgressBar", () => {
  it("renders stages, review budget and human gate actions for the active run", async () => {
    const user = userEvent.setup();
    const run = playbookRun();
    const onAdvance = vi.fn();
    const onCancel = vi.fn();
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        playbooks={[featureFlow]}
        onAdvance={onAdvance}
        onCancel={onCancel}
      />,
    );

    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-playbook-id", "feature-flow");
    expect(bar).toHaveAttribute("data-playbook-status", "waiting_gate");
    expect(bar).toHaveAttribute("data-playbook-run-status", "waiting_gate");
    expect(within(bar).getByText("@feature-flow")).toBeInTheDocument();
    expect(within(bar).getByText("Rework 1/2")).toBeInTheDocument();
    expect(within(bar).getByText("Parallel 0/4")).toBeInTheDocument();
    expect(
      within(bar)
        .getByText("Parallel 0/4")
        .closest("[data-playbook-concurrency]"),
    ).not.toBeNull();

    const stages = within(bar).getByRole("list", { name: "Playbook stages" });
    const scout = within(stages).getByText("Scout").closest("li");
    expect(scout).toHaveAttribute("data-playbook-stage", "scout");
    expect(scout).toHaveAttribute("data-playbook-stage-status", "completed");
    const plan = within(stages).getByText("Confirm Plan").closest("li");
    expect(plan).toHaveAttribute("data-playbook-stage-status", "waiting_gate");
    expect(plan).toHaveAttribute("data-playbook-stage-current", "true");
    const implement = within(stages).getByText("Implement").closest("li");
    expect(implement).toHaveAttribute("data-playbook-stage-status", "pending");

    await user.click(
      within(bar).getByRole("button", { name: "Confirm and continue" }),
    );
    expect(onAdvance).toHaveBeenCalledWith(run);
    expect(within(bar).queryByRole("button", { name: "Skip" })).toBeNull();
    await user.click(within(bar).getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledWith(run);
  });

  it("renders the five-step plan gate with confirm and revision actions", async () => {
    const user = userEvent.setup();
    const run = planGateRun();
    const onAdvance = vi.fn();
    const onRequestPlanRevision = vi.fn();
    const onCancel = vi.fn();
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        workers={[
          worker({ status: "running" }),
          worker({ worker_id: "worker-b", status: "waiting_decision" }),
          worker({ worker_id: "worker-c", status: "completed" }),
        ]}
        maxConcurrency={4}
        onAdvance={onAdvance}
        onRequestPlanRevision={onRequestPlanRevision}
        onCancel={onCancel}
      />,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(within(bar).getByText("Research")).toBeInTheDocument();
    expect(within(bar).getByText("Plan")).toBeInTheDocument();
    expect(within(bar).getByText("Implement")).toBeInTheDocument();
    expect(within(bar).getByText("Review")).toBeInTheDocument();
    expect(within(bar).getByText("Deliver")).toBeInTheDocument();
    // waiting_decision releases its concurrency slot.
    expect(within(bar).getByText("Parallel 1/4")).toBeInTheDocument();
    expect(within(bar).getByText("Rework 0/2")).toBeInTheDocument();
    await user.click(
      within(bar).getByRole("button", { name: "Confirm plan and run" }),
    );
    expect(onAdvance).toHaveBeenCalledWith(run);
    await user.click(
      within(bar).getByRole("button", { name: "Request revision" }),
    );
    expect(onRequestPlanRevision).toHaveBeenCalledWith(run);
    expect(onAdvance).toHaveBeenCalledTimes(1);
    await user.click(within(bar).getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledWith(run);
  });

  it("disables plan confirmation and shows waiting copy until the plan artifact is bound", () => {
    const base = planGateRun();
    const run = planGateRun({
      stages: base.stages.map((stage) =>
        stage.stage_id === "plan_confirm"
          ? { ...stage, plan_artifact_id: null }
          : stage,
      ),
    });
    renderBar(<PlaybookProgressBar runs={[run]} onAdvance={vi.fn()} />);
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(
      within(bar).getByRole("button", { name: "Confirm plan and run" }),
    ).toBeDisabled();
    expect(
      within(bar).getByText(
        "Waiting for Orchestrator to submit a structured plan…",
      ),
    ).toBeVisible();
  });

  it("counts only review rework and excludes queued and waiting-decision workers", () => {
    const run = planGateRun({
      review_round: 1,
      stages: [
        { stage_id: "research", status: "completed", worker_id: "worker-1" },
        {
          stage_id: "plan_confirm",
          status: "waiting_gate",
          worker_id: null,
          plan_directions: [
            {
              direction: "ui-panel",
              goal: "Implement UI panel",
              write_scope: ["src/features/thread/**"],
              verify_commands: ["pnpm test"],
            },
          ],
          plan_scope_conflicts: [],
          plan_artifact_id: "plan-1",
        },
        { stage_id: "implement", status: "pending", worker_id: null },
        {
          stage_id: "review",
          status: "pending",
          worker_id: null,
          rework_count: 1,
        },
        {
          stage_id: "deliver",
          status: "pending",
          worker_id: null,
          rework_count: 3,
        },
      ],
    });
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        workers={[
          worker({ worker_id: "w-queued", status: "queued" }),
          worker({ worker_id: "w-preparing", status: "preparing" }),
          worker({ worker_id: "w-running", status: "running" }),
          worker({ worker_id: "w-approval", status: "waiting_approval" }),
          worker({ worker_id: "w-decision", status: "waiting_decision" }),
          worker({ worker_id: "w-done", status: "completed" }),
        ]}
        maxConcurrency={4}
      />,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(within(bar).getByText("Rework 1/2")).toBeInTheDocument();
    expect(within(bar).getByText("Parallel 3/4")).toBeInTheDocument();
  });

  it("ignores deliver rework_count when the review stage has none", () => {
    const run = planGateRun({
      review_round: 0,
      stages: [
        { stage_id: "research", status: "completed", worker_id: null },
        {
          stage_id: "plan_confirm",
          status: "waiting_gate",
          worker_id: null,
          plan_artifact_id: "plan-1",
        },
        { stage_id: "implement", status: "pending", worker_id: null },
        {
          stage_id: "review",
          status: "pending",
          worker_id: null,
          rework_count: 0,
        },
        {
          stage_id: "deliver",
          status: "pending",
          worker_id: null,
          rework_count: 2,
        },
      ],
    });
    renderBar(<PlaybookProgressBar runs={[run]} />);
    expect(screen.getByTestId("playbook-progress-bar")).toHaveTextContent(
      "Rework 0/2",
    );
  });

  it("exposes human-gate actions as a core Agent Team feature", () => {
    const run = playbookRun();
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        playbooks={[featureFlow]}
        onAdvance={vi.fn()}
        onRequestPlanRevision={vi.fn()}
        onCancel={vi.fn()}
      />,
    );

    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).not.toHaveAttribute("data-plugin-enabled");
    expect(
      within(bar).getByRole("button", { name: "Confirm and continue" }),
    ).toBeEnabled();
    expect(within(bar).getByRole("button", { name: "Cancel" })).toBeEnabled();
    expect(within(bar).getByText("Confirm Plan")).toBeInTheDocument();
  });

  it("selects the latest active run and hides when every run is terminal", () => {
    const completed = playbookRun({
      playbook_run_id: "prun-old",
      status: "completed",
      updated_at: 10,
    });
    const olderActive = playbookRun({
      playbook_run_id: "prun-a",
      updated_at: 20,
    });
    const newerActive = playbookRun({
      playbook_run_id: "prun-b",
      playbook_id: "review-gate",
      updated_at: 30,
    });
    expect(activePlaybookRun([completed, olderActive, newerActive])).toBe(
      newerActive,
    );
    expect(isPlaybookRunActive(completed)).toBe(false);

    const { container, rerender } = renderBar(
      <PlaybookProgressBar runs={[completed]} />,
    );
    expect(container).toBeEmptyDOMElement();

    rerender(
      <PlaybookProgressBar runs={[completed, olderActive, newerActive]} />,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-playbook-id", "review-gate");
  });

  it("falls back to protocol commands and shows only cancel while running", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn();
    const waiting = planGateRun();
    const view = renderBar(
      <PlaybookProgressBar runs={[waiting]} onCommand={onCommand} />,
    );
    await user.click(
      screen.getByRole("button", { name: "Confirm plan and run" }),
    );
    expect(onCommand).toHaveBeenCalledWith(
      playbookAdvanceCommand("thread-1", "prun-plan"),
    );
    const revision = screen.getByRole("button", { name: "Request revision" });
    expect(revision).toBeDisabled();
    await user.click(revision);
    expect(onCommand).not.toHaveBeenCalledWith(
      playbookSkipCommand("thread-1", "prun-plan"),
    );
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCommand).toHaveBeenCalledWith(
      playbookCancelCommand("thread-1", "prun-plan"),
    );

    view.rerender(
      <I18nProvider language="en">
        <PlaybookProgressBar
          runs={[planGateRun({ status: "running" })]}
          onCommand={onCommand}
        />
      </I18nProvider>,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(
      within(bar).queryByRole("button", { name: "Confirm plan and run" }),
    ).toBeNull();
    expect(
      within(bar).queryByRole("button", { name: "Request revision" }),
    ).toBeNull();
    expect(
      within(bar).getByRole("button", { name: "Cancel" }),
    ).toBeInTheDocument();
  });

  it("renders Chinese gate controls and helper labels", () => {
    renderBar(
      <PlaybookProgressBar
        runs={[playbookRun()]}
        playbooks={[featureFlow]}
        onAdvance={vi.fn()}
        onRequestPlanRevision={vi.fn()}
        onCancel={vi.fn()}
      />,
      "zh",
    );
    expect(screen.getByText("返工 1/2")).toBeInTheDocument();
    expect(screen.getByText("并发 0/4")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "确认并继续" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "取消" })).toBeInTheDocument();
  });

  it("formats unknown stage ids and detects an exhausted review budget", () => {
    expect(playbookStageTitle("custom-stage", featureFlow)).toBe(
      "Custom stage",
    );
    expect(playbookStageTitle("plan", featureFlow)).toBe("Confirm Plan");
    expect(
      playbookReviewBudgetExhausted({
        review_round: 2,
        review_rounds_limit: 2,
      }),
    ).toBe(true);
    expect(
      playbookReviewBudgetExhausted({
        review_round: 1,
        review_rounds_limit: 2,
      }),
    ).toBe(false);
    expect(playbookSkipCommand("thread-1", "prun-1")).toEqual({
      method: "agent_team_playbook_run_advance",
      thread_id: "thread-1",
      playbook_run_id: "prun-1",
      note: "skip",
    });
  });
});
