import type {
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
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

function renderBar(ui: ReactElement, language: "en" | "zh" = "en") {
  return render(<I18nProvider language={language}>{ui}</I18nProvider>);
}

describe("PlaybookProgressBar", () => {
  it("renders stages, review budget and human gate actions for the active run", async () => {
    const user = userEvent.setup();
    const run = playbookRun();
    const onAdvance = vi.fn();
    const onSkip = vi.fn();
    const onCancel = vi.fn();
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        playbooks={[featureFlow]}
        pluginEnabled
        onAdvance={onAdvance}
        onSkip={onSkip}
        onCancel={onCancel}
      />,
    );

    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-playbook-id", "feature-flow");
    expect(bar).toHaveAttribute("data-playbook-status", "waiting_gate");
    expect(within(bar).getByText("@feature-flow")).toBeInTheDocument();
    expect(within(bar).getByText("Feature Flow")).toBeInTheDocument();
    expect(
      within(bar).getByText("Waiting for confirmation"),
    ).toBeInTheDocument();
    expect(within(bar).getByText("Review rounds 1/2")).toBeInTheDocument();

    const stages = within(bar).getByRole("list", { name: "Playbook stages" });
    const scout = within(stages).getByText("Scout").closest("li");
    expect(scout).toHaveAttribute("data-playbook-stage", "scout");
    expect(scout).toHaveAttribute("data-playbook-stage-status", "completed");
    const plan = within(stages).getByText("Confirm Plan").closest("li");
    expect(plan).toHaveAttribute("data-playbook-stage-status", "waiting_gate");
    expect(plan).toHaveAttribute("data-playbook-stage-current", "true");
    const implement = within(stages).getByText("Implement").closest("li");
    expect(implement).toHaveAttribute("data-playbook-stage-status", "pending");

    await user.click(within(bar).getByRole("button", { name: "Advance" }));
    expect(onAdvance).toHaveBeenCalledWith(run);
    await user.click(within(bar).getByRole("button", { name: "Skip" }));
    expect(onSkip).toHaveBeenCalledWith(run);
    await user.click(within(bar).getByRole("button", { name: "Cancel" }));
    expect(onCancel).toHaveBeenCalledWith(run);
  });

  it("is read-only while the Agent Team plugin is disabled", () => {
    const run = playbookRun();
    const onAdvance = vi.fn();
    renderBar(
      <PlaybookProgressBar
        runs={[run]}
        playbooks={[featureFlow]}
        pluginEnabled={false}
        onAdvance={onAdvance}
      />,
    );

    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-plugin-enabled", "false");
    expect(
      within(bar).getByText(
        "Read-only while the Agent Team plugin is disabled.",
      ),
    ).toBeInTheDocument();
    expect(within(bar).queryByRole("button", { name: "Advance" })).toBeNull();
    expect(within(bar).queryByRole("button", { name: "Skip" })).toBeNull();
    expect(within(bar).queryByRole("button", { name: "Cancel" })).toBeNull();
    expect(within(bar).getByText("Confirm Plan")).toBeInTheDocument();
    expect(onAdvance).not.toHaveBeenCalled();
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
      <PlaybookProgressBar runs={[completed]} pluginEnabled />,
    );
    expect(container).toBeEmptyDOMElement();

    rerender(
      <PlaybookProgressBar
        runs={[completed, olderActive, newerActive]}
        pluginEnabled
      />,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toHaveAttribute("data-playbook-id", "review-gate");
  });

  it("falls back to protocol commands and shows only cancel while running", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn();
    const waiting = playbookRun();
    const view = renderBar(
      <PlaybookProgressBar
        runs={[waiting]}
        playbooks={[featureFlow]}
        pluginEnabled
        onCommand={onCommand}
      />,
    );
    await user.click(screen.getByRole("button", { name: "Advance" }));
    expect(onCommand).toHaveBeenCalledWith(
      playbookAdvanceCommand("thread-1", "prun-1"),
    );
    await user.click(screen.getByRole("button", { name: "Skip" }));
    expect(onCommand).toHaveBeenCalledWith(
      playbookSkipCommand("thread-1", "prun-1"),
    );
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onCommand).toHaveBeenCalledWith(
      playbookCancelCommand("thread-1", "prun-1"),
    );

    view.rerender(
      <I18nProvider language="en">
        <PlaybookProgressBar
          runs={[playbookRun({ status: "running" })]}
          pluginEnabled
          onCommand={onCommand}
        />
      </I18nProvider>,
    );
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(within(bar).queryByRole("button", { name: "Advance" })).toBeNull();
    expect(within(bar).queryByRole("button", { name: "Skip" })).toBeNull();
    expect(
      within(bar).getByRole("button", { name: "Cancel" }),
    ).toBeInTheDocument();
  });

  it("renders Chinese gate controls and helper labels", () => {
    renderBar(
      <PlaybookProgressBar
        runs={[playbookRun()]}
        playbooks={[featureFlow]}
        pluginEnabled
        onAdvance={vi.fn()}
        onSkip={vi.fn()}
        onCancel={vi.fn()}
      />,
      "zh",
    );
    expect(screen.getByText("等待人工确认")).toBeInTheDocument();
    expect(screen.getByText("评审轮次 1 / 2")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "推进" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "跳过" })).toBeInTheDocument();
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
