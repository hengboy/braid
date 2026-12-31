import type {
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerReplyDecisionParams,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  Approval,
  ToolCallProgress,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "@/lib/i18n";
import { AgentTeamWorkerPanel } from "../features/thread/AgentTeamWorkerPanel";

const THREAD_ID = "thread-1";
const WORKER_ID = "worker-impl-2";

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: WORKER_ID,
    short_id: "impl-2",
    parent_thread_id: THREAD_ID,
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
      anchor_refs: ["src/export/order_query.rs:88"],
      verify_commands: ["cargo test -p order-export"],
      expected_verdict: "done",
      upstream_worker_ids: ["worker-scout-1"],
      parent_context_mode: "pinned_artifacts",
      handoff_digest: "sha256:handoff",
      artifact_refs: ["plan-1"],
      attachment_ids: [],
      workspace_from_worker_id: null,
    },
    status: "completed",
    verdict: "changes_requested",
    result_summary: "Implemented streaming export and tests.",
    error_code: null,
    error_message: null,
    usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 1500,
      cost_usd: 0.01,
    },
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
        diff: "@@ -1 +1 @@\n-old\n+new",
      },
      {
        path: "src/export/csv_stream.rs",
        additions: 74,
        deletions: 6,
      },
    ],
    verification_results: [
      {
        command: "cargo test -p order-export",
        exit_code: 0,
        passed: true,
        timed_out: false,
        duration_ms: 3400,
        output_preview: "test result: ok",
        log_blob_sha256: null,
      },
    ],
    routing_note: "Switched to Codex / gpt-5.4 to avoid upstream Claude.",
    review_round: 1,
    summarized_to_lead: false,
    consumed_by_wait: false,
    item_count: 4,
    turn_count: 2,
    last_sequence: 9,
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

function fileTool(): ToolCallProgress {
  return {
    tool_call_id: "tool-edit-1",
    name: "edit_file",
    status: "completed",
    output_preview: "Edited src/export/order_query.rs",
    blob_sha256: null,
    category: "file_change",
    title: "Edit src/export/order_query.rs",
    input: '{"path":"src/export/order_query.rs"}',
    started_at: 1_700_000_020_000,
    finished_at: 1_700_000_022_000,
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

function turn(
  overrides: Partial<AgentTeamWorkerTurn> = {},
): AgentTeamWorkerTurn {
  return {
    turn_id: "wt-1",
    worker_id: WORKER_ID,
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
        text: "Check the query loop and index.",
        created_at: 1_700_000_015_000,
      },
      {
        item_id: "item-t1",
        ordinal: 2,
        kind: "tool_call",
        tool_call_id: "tool-edit-1",
        text: "edit_file",
        created_at: 1_700_000_019_000,
      },
      {
        item_id: "item-a1",
        ordinal: 3,
        kind: "assistant_text",
        segment_id: "a1",
        text: "Implemented the cursor stream.",
        created_at: 1_700_000_030_000,
      },
    ],
    tool_calls: [fileTool()],
    usage: {
      input_tokens: 2000,
      output_tokens: 800,
      total_tokens: 2800,
      cost_usd: 0.24,
      generation_ms: 4000,
    },
    assistant_message: "Implemented the cursor stream.",
    reasoning_summary: "Check the query loop and index.",
    error_code: null,
    error_message: null,
    auth_required: false,
    created_at: 1_700_000_010_000,
    started_at: 1_700_000_010_000,
    finished_at: 1_700_000_040_000,
    first_token_at: 1_700_000_010_800,
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval_id: "approval-worker-1",
    thread_id: THREAD_ID,
    turn_id: "turn-1",
    subagent_id: null,
    agent_team_worker_id: WORKER_ID,
    kind: "tool_approval",
    status: "pending",
    request: {
      tool_name: "run_command",
      command: "cargo test -p order-export",
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1_700_000_025_000,
    resolved_at: null,
    ...overrides,
  };
}

function workerEvent(
  overrides: Partial<AgentTeamWorkerEvent> = {},
): AgentTeamWorkerEvent {
  return {
    event_id: "ev-1",
    worker_id: WORKER_ID,
    parent_thread_id: THREAD_ID,
    kind: "progress",
    summary: "Reading the worker log",
    percent: 40,
    payload: null,
    created_at: 1_700_000_020_000,
    ...overrides,
  };
}

function workerDecision(
  overrides: Partial<AgentTeamWorkerDecision> = {},
): AgentTeamWorkerDecision {
  return {
    decision_id: "decision-1",
    worker_id: WORKER_ID,
    parent_thread_id: THREAD_ID,
    turn_ordinal: 2,
    question: "Which export format should ship?",
    options: ["CSV", "JSON"],
    recommended_option: "CSV",
    impact: null,
    status: "pending",
    answer_text: null,
    answered_by: null,
    created_at: 1_700_000_030_000,
    resolved_at: null,
    ...overrides,
  };
}

type PanelRenderOptions = {
  worker?: AgentTeamWorkerSummary;
  turns?: AgentTeamWorkerTurn[];
  hot?: AgentTeamWorkerHotSnapshot | null;
  approvals?: Approval[];
  onCommand?: (command: Record<string, unknown>) => unknown;
  onLoadTurns?: (threadId: string, workerId: string) => Promise<unknown>;
  onLoadEvents?: (threadId: string, workerId: string) => Promise<unknown>;
  onReplyDecision?: (
    params: AgentTeamWorkerReplyDecisionParams,
  ) => Promise<unknown> | unknown;
  onOpenFile?: (path: string, line?: number | null) => void;
  onOpenDiff?: (path?: string | null) => void;
  onOpenToolCall?: (tool: ToolCallProgress, title?: string) => void;
};

function panelTree(
  options: PanelRenderOptions,
  callbacks: Pick<Required<PanelRenderOptions>, "onCommand" | "onLoadTurns">,
) {
  return (
    <I18nProvider>
      <AgentTeamWorkerPanel
        threadId={THREAD_ID}
        workerId={WORKER_ID}
        worker={options.worker ?? worker()}
        turns={options.turns ?? [turn()]}
        hot={options.hot ?? null}
        approvals={options.approvals ?? [approval()]}
        onCommand={options.onCommand ?? callbacks.onCommand}
        onLoadTurns={options.onLoadTurns ?? callbacks.onLoadTurns}
        onLoadEvents={options.onLoadEvents}
        onReplyDecision={options.onReplyDecision}
        onOpenFile={options.onOpenFile}
        onOpenDiff={options.onOpenDiff}
        onOpenToolCall={options.onOpenToolCall}
      />
    </I18nProvider>
  );
}

function renderPanel(options: PanelRenderOptions = {}) {
  const onCommand = options.onCommand ?? vi.fn(async () => ({ ok: true }));
  const onLoadTurns =
    options.onLoadTurns ?? vi.fn(async () => ({ turns: [], hot: null }));
  const view = render(panelTree(options, { onCommand, onLoadTurns }));
  return { ...view, onCommand, onLoadTurns };
}

describe("AgentTeamWorkerPanel route B", () => {
  it("renders the compact metadata header with verdict, cumulative use and collapsible packet/routing", async () => {
    const user = userEvent.setup();
    const { onLoadTurns } = renderPanel();
    await waitFor(() =>
      expect(onLoadTurns).toHaveBeenCalledWith(THREAD_ID, WORKER_ID),
    );
    const header = screen.getByTestId("agent-team-worker-panel");
    expect(within(header).getByText("@implementer #impl-2")).toBeVisible();
    expect(
      within(header).getByTestId("agent-worker-panel-verdict"),
    ).toHaveTextContent("changes_requested");
    expect(
      within(header).getByTestId("agent-worker-panel-usage"),
    ).toHaveTextContent("64.2k tok");
    expect(
      within(header).getByTestId("agent-worker-panel-usage"),
    ).toHaveTextContent("$0.31");
    // Routing note and packet start collapsed.
    expect(screen.queryByTestId("agent-worker-task-packet")).toBeNull();
    await user.click(screen.getByTestId("agent-worker-packet-toggle"));
    const packet = screen.getByTestId("agent-worker-task-packet");
    expect(packet).toHaveTextContent("Implement cursor streaming export");
    expect(packet).toHaveTextContent("src/export/**");
    expect(packet).toHaveTextContent("cargo test -p order-export");
    expect(packet).toHaveTextContent("worker-scout-1");
    expect(packet).toHaveTextContent("plan-1");
    expect(
      within(packet).getByTestId("agent-worker-panel-routing-note"),
    ).toHaveTextContent("Switched to Codex / gpt-5.4");
  });

  it("renders multi-turn conversation with the Main Session atomic components", async () => {
    const user = userEvent.setup();
    const onOpenFile = vi.fn();
    const onOpenDiff = vi.fn();
    const onOpenToolCall = vi.fn();
    const turns = [
      turn(),
      turn({
        turn_id: "wt-2",
        ordinal: 2,
        status: "completed",
        user_message: {
          text: "Fix the review findings",
          attachments: [],
        },
        items: [
          {
            item_id: "item-a2",
            ordinal: 1,
            kind: "assistant_text",
            segment_id: "a2",
            text: "Fixed both findings.",
            created_at: 1_700_000_050_000,
          },
        ],
        tool_calls: [],
        assistant_message: "Fixed both findings.",
        reasoning_summary: null,
        usage: {
          input_tokens: 500,
          output_tokens: 100,
          total_tokens: 600,
          cost_usd: 0.07,
          generation_ms: 1000,
        },
        created_at: 1_700_000_045_000,
        started_at: 1_700_000_045_000,
        finished_at: 1_700_000_055_000,
        first_token_at: 1_700_000_045_500,
      }),
    ];
    renderPanel({ turns, onOpenFile, onOpenDiff, onOpenToolCall });

    expect(screen.getByText("Implement cursor streaming export")).toBeVisible();
    expect(screen.getByText("Fix the review findings")).toBeVisible();
    expect(screen.getByText("Turn #1 · Initial dispatch")).toBeVisible();
    expect(screen.getByText("Turn #2 · Follow-up")).toBeVisible();
    const firstTurn = document.querySelector(
      '[data-agent-worker-turn="wt-1"]',
    ) as HTMLElement;
    expect(firstTurn).not.toBeNull();
    // ThoughtRow folds the reasoning chain and reveals it on click.
    expect(
      within(firstTurn).getByText("Check the query loop and index."),
    ).toBeVisible();
    const thought = firstTurn.querySelector("[data-work-reasoning]");
    expect(thought).not.toBeNull();
    await user.click(thought?.querySelector("summary") as HTMLElement);
    expect(
      within(firstTurn).getByText(/Check the query loop and index\./),
    ).toBeVisible();
    // WorkLog folds structured tools; expanding shows ToolCallInspector with diff.
    const workLog = firstTurn.querySelector("[data-work-fold]") as HTMLElement;
    expect(workLog).not.toBeNull();
    const summary = workLog.querySelector(
      "[data-work-log-summary]",
    ) as HTMLElement;
    expect(summary).not.toBeNull();
    await user.click(summary);
    const toolRowTitle = await within(firstTurn).findByText(
      "Edit src/export/order_query.rs",
    );
    expect(toolRowTitle).toBeVisible();
    const toolButton = toolRowTitle.closest("button") as HTMLElement | null;
    expect(toolButton).not.toBeNull();
    await user.click(toolButton as HTMLElement);
    expect(await within(firstTurn).findByText("+new")).toBeVisible();
    // Assistant markdown, TTFT/TPS and turn usage.
    expect(
      within(firstTurn).getByText("Implemented the cursor stream."),
    ).toBeVisible();
    expect(document.querySelector('[data-testid="turn-ttft"]')).not.toBeNull();
    expect(document.querySelector('[data-testid="turn-tps"]')).not.toBeNull();
    // ApprovalCard and ChangedFilesSummaryCard reuse.
    expect(screen.getByText("Approval required")).toBeVisible();
    const changed = screen.getByLabelText("Changed files");
    expect(changed).toHaveTextContent("+170");
    expect(changed).toHaveTextContent("-34");
    const changedToggle = changed.querySelector("button") as HTMLElement | null;
    expect(changedToggle).not.toBeNull();
    await user.click(changedToggle as HTMLElement);
    expect(screen.getAllByText(/order_query\.rs/).length).toBeGreaterThan(0);
  });

  it("renders passed verification gate results from the worker summary", () => {
    renderPanel();
    const gate = screen.getByTestId("agent-worker-verification");
    expect(gate).toBeVisible();
    expect(gate).toHaveAttribute("data-verification-passed", "true");
    expect(gate).toHaveTextContent("Verification Gate passed");
    const command = gate.querySelector(
      '[data-agent-worker-verification-command="cargo test -p order-export"]',
    ) as HTMLElement | null;
    expect(command).not.toBeNull();
    expect(command).toHaveTextContent("cargo test -p order-export ✓");
    expect(command).toHaveTextContent("3.4s");
    expect(command).toHaveAttribute("title", "test result: ok");
    const output = command?.querySelector(
      "[data-agent-worker-verification-output]",
    ) as HTMLElement | null;
    expect(output).toBeVisible();
    expect(output).toHaveTextContent("test result: ok");
  });

  it("renders failed, exit-code and timed-out verification results in the worker panel", () => {
    renderPanel({
      worker: worker({
        verification_results: [
          {
            command: "pnpm lint",
            exit_code: 2,
            passed: false,
            timed_out: false,
            duration_ms: 1250,
            output_preview: "lint failed\nERROR no-unused-vars",
            log_blob_sha256: null,
          },
          {
            command: "pnpm test",
            exit_code: null,
            passed: false,
            timed_out: true,
            duration_ms: 30000,
            output_preview: "test command timed out",
            log_blob_sha256: null,
          },
        ],
      }),
    });
    const gate = screen.getByTestId("agent-worker-verification");
    expect(gate).toBeVisible();
    expect(gate).toHaveAttribute("data-verification-passed", "false");
    expect(gate).toHaveTextContent("Verification Gate failed");
    const commands = gate.querySelectorAll(
      "[data-agent-worker-verification-command]",
    );
    expect(commands).toHaveLength(2);
    const lint = gate.querySelector(
      '[data-agent-worker-verification-command="pnpm lint"]',
    ) as HTMLElement | null;
    expect(lint).not.toBeNull();
    expect(lint).toHaveTextContent("pnpm lint ✗");
    expect(lint).toHaveTextContent("1.3s");
    expect(lint).toHaveTextContent("exit 2");
    expect(
      lint?.querySelector("[data-agent-worker-verification-output]"),
    ).toHaveTextContent("lint failed");
    const test = gate.querySelector(
      '[data-agent-worker-verification-command="pnpm test"]',
    ) as HTMLElement | null;
    expect(test).not.toBeNull();
    expect(test).toHaveTextContent("pnpm test ✗");
    expect(test).toHaveTextContent("30.0s");
    expect(test).toHaveTextContent("Timed out");
    expect(
      test?.querySelector("[data-agent-worker-verification-output]"),
    ).toHaveTextContent("test command timed out");
  });

  it("renders the live hot snapshot as a streaming incremental turn", () => {
    const hot: AgentTeamWorkerHotSnapshot = {
      worker_id: WORKER_ID,
      turn_id: "wt-live",
      delta_seq: 5,
      base_seq: 0,
      first_token_at: 1_700_000_060_400,
      text: "Streaming answer in progress",
      reasoning: "Thinking live",
      active_tools: [
        {
          tool_call_id: "tool-live",
          name: "run_command",
          status: "running",
          output_preview: "running",
          blob_sha256: null,
          category: "command",
          title: "run_command",
          input: "cargo test",
        },
      ],
      items: [
        {
          item_id: "live-r1",
          ordinal: 1,
          kind: "reasoning",
          text: "Thinking live",
          created_at: 1_700_000_060_100,
        },
        {
          item_id: "live-t1",
          ordinal: 2,
          kind: "tool_call",
          tool_call_id: "tool-live",
          text: "run_command",
          created_at: 1_700_000_060_200,
        },
        {
          item_id: "live-a1",
          ordinal: 3,
          kind: "assistant_text",
          text: "Streaming answer in progress",
          created_at: 1_700_000_060_300,
        },
      ],
      approx_bytes: 120,
      overflow_blob_sha256: null,
      overflow_truncated: false,
    };
    renderPanel({ turns: [], hot });
    const live = document.querySelector(
      '[data-agent-worker-turn="wt-live"]',
    ) as HTMLElement;
    expect(live).not.toBeNull();
    expect(live).toHaveAttribute("data-agent-worker-turn-status", "running");
    expect(
      within(live).getByText("Streaming answer in progress"),
    ).toBeVisible();
    expect(within(live).getByText("Thinking live")).toBeVisible();
  });

  it("sends Follow-up for a finished worker and Steer/Cancel for a running one", async () => {
    const user = userEvent.setup();
    const { onCommand, rerender } = renderPanel({
      worker: worker({ status: "completed" }),
    });
    const followup = screen.getByLabelText("Follow up with Agent Worker");
    await user.type(followup, "Verify the fix");
    await user.click(screen.getByRole("button", { name: "Send follow-up" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_followup",
          thread_id: THREAD_ID,
          worker_id: WORKER_ID,
          text: "Verify the fix",
        }),
      ),
    );

    const onCommandRunning = vi.fn(async () => ({ ok: true }));
    rerender(
      <I18nProvider>
        <AgentTeamWorkerPanel
          threadId={THREAD_ID}
          workerId={WORKER_ID}
          worker={worker({ status: "running", finished_at: null })}
          turns={[turn({ status: "running" })]}
          approvals={[]}
          onCommand={onCommandRunning}
        />
      </I18nProvider>,
    );
    const steer = screen.getByLabelText("Steer Agent Worker");
    await user.type(steer, "Focus on tests");
    await user.click(screen.getByRole("button", { name: "Send steer" }));
    await waitFor(() =>
      expect(onCommandRunning).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_steer",
          thread_id: THREAD_ID,
          worker_id: WORKER_ID,
          text: "Focus on tests",
        }),
      ),
    );
    await user.click(
      screen.getByRole("button", { name: "Cancel Agent Worker" }),
    );
    await waitFor(() =>
      expect(onCommandRunning).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_cancel",
          thread_id: THREAD_ID,
          worker_id: WORKER_ID,
        }),
      ),
    );
  });

  it("keeps historical worker detail interactive as a core feature", () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    renderPanel({ onCommand });
    expect(screen.queryByTestId("worker-readonly-notice")).toBeNull();
    expect(screen.getByLabelText("Follow up with Agent Worker")).toBeVisible();
    expect(screen.getByLabelText("Follow up with Agent Worker")).toBeEnabled();
    expect(screen.queryByLabelText("Steer Agent Worker")).toBeNull();
    expect(screen.getByText("Implemented the cursor stream.")).toBeVisible();
    expect(screen.getByTestId("agent-worker-packet-toggle")).toBeEnabled();
    expect(screen.getByRole("button", { name: "Approve" })).toBeVisible();
    expect(onCommand).not.toHaveBeenCalled();
  });

  it("localizes the Agent Team worker panel in Chinese", () => {
    render(
      <I18nProvider language="zh">
        <AgentTeamWorkerPanel
          threadId={THREAD_ID}
          workerId={WORKER_ID}
          worker={worker()}
          turns={[turn()]}
          approvals={[]}
          onCommand={vi.fn()}
        />
      </I18nProvider>,
    );
    expect(screen.queryByTestId("worker-readonly-notice")).toBeNull();
    expect(screen.getByText("Implemented the cursor stream.")).toBeVisible();
    expect(screen.getByText("已完成")).toBeVisible();
  });

  it("reloads worker events and decisions when status or progress advances", async () => {
    const onLoadEvents = vi
      .fn()
      .mockResolvedValueOnce({
        events: [
          workerEvent({
            event_id: "ev-1",
            summary: "Reading the worker log",
          }),
        ],
        decisions: [],
      })
      .mockResolvedValueOnce({
        events: [
          workerEvent({
            event_id: "ev-1",
            summary: "Reading the worker log",
          }),
          workerEvent({
            event_id: "ev-2",
            kind: "decision_requested",
            summary: "Asked which export format to ship",
            percent: null,
            created_at: 1_700_000_040_000,
          }),
        ],
        decisions: [workerDecision({ decision_id: "decision-1" })],
      });
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onLoadTurns = vi.fn(async () => ({ turns: [], hot: null }));
    const { rerender } = renderPanel({
      worker: worker({
        status: "running",
        progress_updated_at: 1_700_000_020_000,
      }),
      onCommand,
      onLoadTurns,
      onLoadEvents,
    });
    await waitFor(() => expect(onLoadEvents).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("Reading the worker log")).toBeVisible();
    expect(screen.queryByText("Asked which export format to ship")).toBeNull();

    rerender(
      panelTree(
        {
          worker: worker({
            status: "waiting_decision",
            progress_updated_at: 1_700_000_045_000,
            pending_decision: workerDecision({ decision_id: "decision-1" }),
          }),
          onCommand,
          onLoadTurns,
          onLoadEvents,
        },
        { onCommand, onLoadTurns },
      ),
    );

    await waitFor(() => expect(onLoadEvents).toHaveBeenCalledTimes(2));
    expect(
      await screen.findByText("Asked which export format to ship"),
    ).toBeVisible();
    expect(
      screen.getAllByText("Which export format should ship?").length,
    ).toBeGreaterThan(0);
  });

  it("re-enables decision replies for a second waiting_decision cycle of the same worker", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onLoadTurns = vi.fn(async () => ({ turns: [], hot: null }));
    const waiting = (decisionId: string, question: string) =>
      worker({
        status: "waiting_decision",
        pending_decision: workerDecision({ decision_id: decisionId, question }),
      });
    const { rerender } = renderPanel({
      worker: waiting("decision-1", "Which export format should ship?"),
      onCommand,
      onLoadTurns,
    });
    await user.type(screen.getByLabelText("Reply to worker decision"), "CSV");
    await user.click(
      screen.getByRole("button", { name: "Send decision reply" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_reply_decision",
          decision_id: "decision-1",
          text: "CSV",
        }),
      ),
    );
    expect(screen.getByLabelText("Reply to worker decision")).toBeDisabled();
    expect(
      screen.getByText("Decision sent · the worker resumes automatically"),
    ).toBeVisible();

    rerender(
      panelTree(
        {
          worker: worker({ status: "running", finished_at: null }),
          onCommand,
          onLoadTurns,
        },
        { onCommand, onLoadTurns },
      ),
    );
    rerender(
      panelTree(
        {
          worker: waiting("decision-2", "Which branch should merge first?"),
          onCommand,
          onLoadTurns,
        },
        { onCommand, onLoadTurns },
      ),
    );

    const secondInput = screen.getByLabelText("Reply to worker decision");
    expect(secondInput).toBeEnabled();
    expect(secondInput).toHaveValue("");
    await user.type(secondInput, "JSON");
    await user.click(
      screen.getByRole("button", { name: "Send decision reply" }),
    );
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "agent_team_worker_reply_decision",
          decision_id: "decision-2",
          text: "JSON",
        }),
      ),
    );
  });
});
