import type {
  AgentTeamPlaybookRun,
  AgentTeamWorkerSummary,
  SubagentSummary,
  Thread,
  ThreadArtifact,
  ToolCallProgress,
  Turn,
  Workspace,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import {
  createFakeClient,
  dispatched,
  thread as harnessThread,
  hostDescriptor,
  openThread,
  renderApp,
  seedThread,
} from "./support/app-flow-harness";

const ROOT = "/work/braid";
const CARD_MARKDOWN = `# 实施方案\n\n${"x".repeat(450)}`;
const UPDATED_CARD_MARKDOWN = `# 实施方案\n\n${"y".repeat(450)}`;
const CARD_PATH =
  "/Users/me/Library/Application Support/Braid/session-documents/thread-1/turn-card.md";
const REPORT_PATH =
  "/Users/me/Library/Application Support/Braid/session-documents/thread-1/turn-report.md";

function workspace(): Workspace {
  return {
    workspace_id: "ws-1",
    project_id: "proj-1",
    kind: "main",
    status: "active",
    branch_name: "main",
    worktree_path: ROOT,
    base_branch: null,
    created_at: 1,
    updated_at: 2,
  };
}

function thread(): Thread {
  return {
    thread_id: "thread-1",
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Artifact thread",
    status: "idle",
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet-4.6",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
  };
}

function writeTool(
  id: string,
  path: string,
  finishedAt: number,
  isNew = true,
): ToolCallProgress {
  return {
    tool_call_id: id,
    name: "write",
    status: "completed",
    output_preview: null,
    blob_sha256: null,
    category: "file_change",
    finished_at: finishedAt,
    metadata: { files: [{ path, is_new: isNew }], todos: [] },
  };
}

function turn(
  toolCalls: ToolCallProgress[],
  overrides: Partial<Turn> = {},
): Turn {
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
    user_message: { text: "write docs", attachments: [] },
    usage: {
      input_tokens: 100,
      output_tokens: 50,
      total_tokens: 150,
      cost_usd: 0.01,
    },
    error_code: null,
    error_message: null,
    wait: null,
    created_at: 1,
    started_at: 1,
    finished_at: 10,
    assistant_message: null,
    reasoning_summary: null,
    assistant_blob_sha256: null,
    checkpoint_id: null,
    tool_calls: toolCalls,
    items: [],
    rolled_back_at: null,
    rolled_back_by_checkpoint_id: null,
    ...overrides,
  };
}

function cardTurn(overrides: Partial<Turn> = {}): Turn {
  return turn([], {
    turn_id: "turn-card",
    assistant_message: CARD_MARKDOWN,
    finished_at: 20,
    ...overrides,
  });
}

/** A legacy write-only turn whose newly created documents must never list. */
function legacyWriteTurn(): Turn {
  return turn(
    [
      writeTool("plan-write", `${ROOT}/.ai-workflow/plans/feature/plan.md`, 5),
      writeTool("external-doc", "/Users/me/Documents/export-benchmark.html", 4),
      writeTool("code-edit", `${ROOT}/src/app.ts`, 6),
    ],
    { turn_id: "turn-legacy-write", finished_at: 10 },
  );
}

function defaultTurns(): Turn[] {
  return [cardTurn(), legacyWriteTurn()];
}

function subagent(overrides: Partial<SubagentSummary> = {}): SubagentSummary {
  return {
    subagent_id: "sa-doc",
    thread_id: "thread-1",
    parent_turn_id: "turn-legacy-write",
    parent_tool_call_id: null,
    provider: "opencode",
    model: "claude-sonnet-4",
    title: "Write docs",
    status: "completed",
    progress: null,
    result_preview: null,
    error_code: null,
    started_at: 5,
    finished_at: 9,
    changed_files: [
      {
        path: `${ROOT}/docs/subagent-report-w1.md`,
        additions: 64,
        deletions: 0,
        is_new: true,
      },
    ],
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

function worker(
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: "worker-scout",
    short_id: "scout-1",
    parent_thread_id: "thread-1",
    parent_turn_id: "turn-1",
    trigger_source: "user_mention",
    agent_id: "scout",
    title: "Research export bottleneck",
    provider: "opencode",
    provider_session_id: null,
    model: "deepseek-v4.1-flash",
    reasoning_effort: "high",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "Research export bottleneck",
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
    status: "completed",
    verdict: "done",
    result_summary: "Found the bottleneck.",
    error_code: null,
    error_message: null,
    usage: null,
    total_usage: {
      input_tokens: 1000,
      output_tokens: 500,
      total_tokens: 18400,
      cost_usd: 0.012,
    },
    changed_files: [
      {
        path: "docs/scout-report-w1.md",
        additions: 64,
        deletions: 0,
        is_new: true,
      },
      {
        path: "src/export/code.ts",
        additions: 10,
        deletions: 0,
        is_new: true,
      },
    ],
    verification_results: [],
    routing_note: null,
    review_round: 0,
    summarized_to_lead: true,
    consumed_by_wait: false,
    item_count: 0,
    turn_count: 1,
    last_sequence: 0,
    created_at: 1,
    started_at: 1,
    finished_at: 30,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: true,
    playbook_run_id: null,
    ...overrides,
  };
}

function persistedDocument(
  overrides: Partial<ThreadArtifact> = {},
): ThreadArtifact {
  return {
    artifact_id: "artifact-card-plan",
    thread_id: "thread-1",
    path: CARD_PATH,
    title: "实施方案",
    kind: "plan",
    source: "card_document",
    source_worker_id: null,
    pinned: false,
    created_at: 100,
    updated_at: 500,
    ...overrides,
  };
}

function defaultArtifacts(): ThreadArtifact[] {
  return [
    persistedDocument(),
    persistedDocument({
      artifact_id: "artifact-card-report",
      path: REPORT_PATH,
      title: "性能测试报告",
      kind: "report",
      updated_at: 400,
    }),
    persistedDocument({
      artifact_id: "artifact-legacy-workspace",
      path: ".ai-workflow/plans/feature/plan.md",
      title: "Feature plan",
      kind: "plan",
      source: "workspace",
      pinned: true,
      updated_at: 900,
    }),
    persistedDocument({
      artifact_id: "artifact-legacy-session",
      path: "/Users/me/Documents/legacy-session.md",
      title: "Legacy session",
      kind: "doc",
      source: "main_session",
      updated_at: 800,
    }),
    persistedDocument({
      artifact_id: "artifact-legacy-worker",
      path: `${ROOT}/docs/scout-report-w1.md`,
      title: "scout-report-w1.md",
      kind: "report",
      source: "agent_worker",
      source_worker_id: "worker-scout",
      updated_at: 700,
    }),
  ];
}

function renderWorkspace(
  options: {
    pluginEnabled?: boolean;
    turns?: Turn[];
    subagents?: SubagentSummary[];
    workers?: AgentTeamWorkerSummary[];
    artifacts?: ThreadArtifact[];
    playbookRuns?: AgentTeamPlaybookRun[];
    onOpenFile?: (path: string, line?: number | null) => void;
    onCommand?: (command: Record<string, unknown>) => unknown;
  } = {},
) {
  const onCommand = options.onCommand ?? vi.fn(async () => ({ ok: true }));
  const onOpenFile = options.onOpenFile ?? vi.fn();
  const turns = options.turns ?? defaultTurns();
  const workers = options.workers ?? [worker()];
  const subagents = options.subagents ?? [subagent()];
  const artifacts = options.artifacts ?? defaultArtifacts();
  const build = (nextTurns: Turn[]) => (
    <ThreadWorkspace
      thread={thread()}
      turns={nextTurns}
      queuedTurns={[]}
      approvals={[]}
      workspace={workspace()}
      onComposerSubmit={vi.fn()}
      onCommand={onCommand}
      onGetBlob={async () => new Blob()}
      reviewOpen={false}
      onToggleReview={() => undefined}
      onOpenFile={onOpenFile}
      subagents={subagents}
      agentTeamWorkers={workers}
      threadArtifacts={artifacts}
      playbookRuns={options.playbookRuns ?? []}
      onOpenAgentTeamWorker={vi.fn()}
    />
  );
  const view = render(build(turns));
  return {
    ...view,
    onCommand,
    onOpenFile,
    rerenderTurns: (nextTurns: Turn[]) => view.rerender(build(nextTurns)),
  };
}

describe("ThreadWorkspace Artifacts integration", () => {
  it("renders only persisted card documents with badge, open and pin actions", async () => {
    const user = userEvent.setup();
    const onOpenFile = vi.fn();
    const onCommand = vi.fn(async () => ({ ok: true }));
    renderWorkspace({ onOpenFile, onCommand });

    expect(
      screen.queryByText("Deliverables"),
      "reuses the single Artifacts surface",
    ).toBeNull();
    expect(screen.getAllByTestId("session-context-artifacts")).toHaveLength(1);
    await user.click(screen.getByTestId("session-context-artifacts-toggle"));
    const section = screen.getByTestId("session-context-artifacts");
    const rows = Array.from(
      section.querySelectorAll("[data-session-context-artifact]"),
    );
    expect(
      rows.map((row) => row.getAttribute("data-session-context-artifact")),
    ).toEqual([CARD_PATH, REPORT_PATH]);

    // Legacy file_change writes, subagent/worker files and old persisted rows
    // never enter the document list.
    expect(section.textContent).not.toContain(
      ".ai-workflow/plans/feature/plan.md",
    );
    expect(section.textContent).not.toContain("export-benchmark.html");
    expect(section.textContent).not.toContain("src/app.ts");
    expect(section.textContent).not.toContain("scout-report-w1.md");
    expect(section.textContent).not.toContain("subagent-report-w1.md");
    expect(section.textContent).not.toContain("legacy-session.md");

    const planRow = section.querySelector(
      `[data-session-context-artifact="${CARD_PATH}"]`,
    ) as HTMLElement;
    expect(planRow).toHaveAttribute("data-artifact-kind", "plan");
    expect(
      within(planRow).getByTestId("session-context-artifact-kind"),
    ).toHaveTextContent("Plan");
    const reportRow = section.querySelector(
      `[data-session-context-artifact="${REPORT_PATH}"]`,
    ) as HTMLElement;
    expect(reportRow).toHaveAttribute("data-artifact-kind", "report");
    expect(
      within(reportRow).getByTestId("session-context-artifact-kind"),
    ).toHaveTextContent("Report");

    await user.click(reportRow);
    expect(onOpenFile).toHaveBeenCalledWith(REPORT_PATH);

    // Pinned card rows persist through thread_artifact_set_pinned.
    const planPin = section.querySelector(
      `[data-session-context-artifact-pin="${CARD_PATH}"]`,
    ) as HTMLElement;
    await user.click(planPin);
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "thread_artifact_set_pinned",
        thread_id: "thread-1",
        artifact_id: "artifact-card-plan",
        pinned: true,
      }),
    );
  });

  it("auto-saves card documents once and only resends changed content", async () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    const { rerenderTurns } = renderWorkspace({
      onCommand,
      turns: [cardTurn()],
      artifacts: [],
    });

    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "thread_artifact_save_document",
        thread_id: "thread-1",
        turn_id: "turn-card",
        title: "实施方案",
        kind: "plan",
        markdown: CARD_MARKDOWN,
      }),
    );
    expect(onCommand).toHaveBeenCalledTimes(1);

    // A refreshed snapshot with the same card content is not sent again.
    rerenderTurns([cardTurn()]);
    expect(onCommand).toHaveBeenCalledTimes(1);

    // Changed card content is saved again.
    rerenderTurns([cardTurn({ assistant_message: UPDATED_CARD_MARKDOWN })]);
    expect(onCommand).toHaveBeenCalledTimes(2);
    expect(onCommand).toHaveBeenLastCalledWith({
      method: "thread_artifact_save_document",
      thread_id: "thread-1",
      turn_id: "turn-card",
      title: "实施方案",
      kind: "plan",
      markdown: UPDATED_CARD_MARKDOWN,
    });
  });

  it("retries a rejected card save", async () => {
    const onCommand = vi.fn(async () => ({ ok: false }));
    const { rerenderTurns } = renderWorkspace({
      onCommand,
      turns: [cardTurn()],
      artifacts: [],
    });

    await waitFor(() => expect(onCommand).toHaveBeenCalledTimes(1));
    await Promise.resolve();
    rerenderTurns([cardTurn()]);
    expect(onCommand).toHaveBeenCalledTimes(2);
  });

  it("does not save legacy file_change, subagent or worker documents", async () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    renderWorkspace({
      onCommand,
      turns: [legacyWriteTurn()],
      artifacts: [],
    });
    expect(screen.queryByTestId("session-context-artifacts")).toBeNull();
    expect(onCommand).not.toHaveBeenCalled();
  });

  it("keeps generic Artifacts available as a core feature", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onOpenFile = vi.fn();
    renderWorkspace({
      onCommand,
      onOpenFile,
    });
    const section = screen.getByTestId("session-context-artifacts");
    expect(section).toBeVisible();
    await user.click(screen.getByTestId("session-context-artifacts-toggle"));
    const planPin = section.querySelector(
      `[data-session-context-artifact-pin="${CARD_PATH}"]`,
    ) as HTMLElement;
    expect(planPin).toBeEnabled();
    await user.click(planPin);
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "thread_artifact_set_pinned",
          artifact_id: "artifact-card-plan",
        }),
      ),
    );
    expect(
      screen.queryByTestId("session-context-agent-workers-readonly"),
    ).toBeNull();
  });

  it("pins a worker report through the worker-only derived helper", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    renderWorkspace({
      onCommand,
      turns: [],
      artifacts: [],
    });
    const workerRow = await screen.findByTestId(
      "agent-team-worker-worker-scout",
    );
    await user.click(within(workerRow).getByRole("button", { name: "Pin" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith(
        expect.objectContaining({
          method: "thread_artifact_upsert",
          thread_id: "thread-1",
          path: `${ROOT}/docs/scout-report-w1.md`,
          title: "scout-report-w1.md",
          kind: "report",
          source: "agent_worker",
          source_worker_id: "worker-scout",
          pinned: true,
        }),
      ),
    );
    // The worker report row still never enters the Artifacts list.
    expect(screen.queryByTestId("session-context-artifacts")).toBeNull();
  });

  it("reflects a persisted pinned worker artifact and unpins it through thread_artifact_set_pinned", async () => {
    const user = userEvent.setup();
    const onCommand = vi.fn(async () => ({ ok: true }));
    renderWorkspace({
      onCommand,
      turns: [],
      artifacts: [
        persistedDocument(),
        persistedDocument({
          artifact_id: "artifact-worker-report",
          path: `${ROOT}/docs/scout-report-w1.md`,
          title: "scout-report-w1.md",
          kind: "report",
          source: "agent_worker",
          source_worker_id: "worker-scout",
          pinned: true,
          updated_at: 700,
        }),
      ],
    });
    const workerRow = await screen.findByTestId(
      "agent-team-worker-worker-scout",
    );
    await user.click(within(workerRow).getByRole("button", { name: "Pinned" }));
    await waitFor(() =>
      expect(onCommand).toHaveBeenCalledWith({
        method: "thread_artifact_set_pinned",
        thread_id: "thread-1",
        artifact_id: "artifact-worker-report",
        pinned: false,
      }),
    );

    // The persisted worker row still never enters the Artifacts document list.
    await user.click(screen.getByTestId("session-context-artifacts-toggle"));
    const section = screen.getByTestId("session-context-artifacts");
    expect(
      Array.from(
        section.querySelectorAll("[data-session-context-artifact]"),
      ).map((row) => row.getAttribute("data-session-context-artifact")),
    ).toEqual([CARD_PATH]);
    expect(section.textContent).not.toContain("scout-report-w1.md");
  });
});

describe("App persisted Artifacts wiring", () => {
  it("renders store thread artifacts, pins them through RPC and opens preview tabs", async () => {
    const user = userEvent.setup();
    const client = createFakeClient();
    client.store.setHostDescriptor(client.hostId, hostDescriptor());
    const seeded = seedThread(
      client,
      harnessThread({ title: "Artifact persisted thread" }),
      { turns: [] },
    );
    client.http.listThreads.mockResolvedValue([seeded]);
    const artifact: ThreadArtifact = {
      artifact_id: "artifact-1",
      thread_id: seeded.thread_id,
      path: "docs/feature-plan.md",
      title: "Feature plan",
      kind: "plan",
      source: "card_document",
      source_worker_id: null,
      pinned: false,
      created_at: 100,
      updated_at: 100,
    };
    client.store.setThreadArtifacts(client.hostId, seeded.thread_id, [
      artifact,
    ]);
    renderApp(client);
    await openThread("Artifact persisted thread");

    const panel = document.querySelector(
      '[data-testid="session-context-panel"]',
    ) as HTMLElement;
    const section = within(panel).getByTestId("session-context-artifacts");
    await user.click(
      within(section).getByTestId("session-context-artifacts-toggle"),
    );
    const row = section.querySelector(
      '[data-session-context-artifact="docs/feature-plan.md"]',
    ) as HTMLElement;
    expect(row).toHaveAttribute("data-artifact-kind", "plan");
    await user.click(row);
    await waitFor(() =>
      expect(
        document.querySelector('[data-workbench-tab-kind="file"]'),
      ).not.toBeNull(),
    );
    const pin = section.querySelector(
      '[data-session-context-artifact-pin="docs/feature-plan.md"]',
    ) as HTMLElement;
    await user.click(pin);
    await waitFor(() =>
      expect(dispatched(client, "thread_artifact_set_pinned")).toHaveLength(1),
    );
    expect(dispatched(client, "thread_artifact_set_pinned")[0]).toMatchObject({
      method: "thread_artifact_set_pinned",
      thread_id: seeded.thread_id,
      artifact_id: "artifact-1",
      pinned: true,
    });
  });
});

describe("ThreadWorkspace PlaybookProgressBar wiring", () => {
  const run: AgentTeamPlaybookRun = {
    playbook_run_id: "prun-1",
    thread_id: "thread-1",
    playbook_id: "feature-flow",
    status: "waiting_gate",
    current_stage_index: 1,
    stages: [
      { stage_id: "scout", status: "completed", worker_id: "worker-scout" },
      { stage_id: "plan", status: "waiting_gate", worker_id: null },
      { stage_id: "implement", status: "pending", worker_id: null },
    ],
    review_round: 1,
    review_rounds_limit: 2,
    started_at: 1,
    updated_at: 3,
    completed_at: null,
  };

  it("renders the persisted playbook progress bar above the timeline", () => {
    renderWorkspace({ playbookRuns: [run] });
    const bar = screen.getByTestId("playbook-progress-bar");
    expect(bar).toBeVisible();
    expect(bar).toHaveAttribute("data-playbook-id", "feature-flow");
    expect(bar).not.toHaveAttribute("data-plugin-enabled");
    expect(bar).toHaveTextContent("@feature-flow");
  });
});
