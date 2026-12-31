import type {
  AgentTeamWorkerSummary,
  Approval,
  Thread,
} from "@braid/protocol-ts";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "@/lib/i18n";
import { AgentTeamWorkerPanel } from "../features/thread/AgentTeamWorkerPanel";
import { AgentTeamWorkerRow } from "../features/thread/AgentTeamWorkerRow";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { makeHostDescriptor } from "./host-fixtures";

const THREAD_ID = "thread-1";
const WORKER_ID = "worker-impl-2";
const WORKER_APPROVAL_COMMAND = "cargo test -p worker-only";

function thread(): Thread {
  return {
    thread_id: THREAD_ID,
    project_id: "proj-1",
    workspace_id: "ws-1",
    title: "Worker approvals",
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
  };
}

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
    status: "waiting_approval",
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
    created_at: 1_700_000_000_000,
    started_at: 1_700_000_010_000,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: false,
    playbook_run_id: null,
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
      command: WORKER_APPROVAL_COMMAND,
      payload: null,
    },
    decision: null,
    resolved_by_client: null,
    created_at: 1_700_000_020_000,
    resolved_at: null,
    ...overrides,
  };
}

function renderWorkspace(approvals: Approval[]) {
  return render(
    <ThreadWorkspace
      descriptor={makeHostDescriptor()}
      thread={thread()}
      turns={[]}
      queuedTurns={[]}
      approvals={approvals}
      onComposerSubmit={vi.fn()}
      onCommand={vi.fn(async () => ({ ok: true }))}
      onGetBlob={vi.fn(async () => new Blob())}
      reviewOpen={false}
      onToggleReview={vi.fn()}
      agentTeamWorkers={[worker()]}
    />,
  );
}

describe("ThreadWorkspace worker approval filtering", () => {
  it("renders a worker-owned approval once on the inline worker card and keeps main approvals separate", () => {
    renderWorkspace([
      approval(),
      approval({
        approval_id: "approval-main-1",
        agent_team_worker_id: null,
        request: {
          tool_name: "shell",
          command: "rm -rf /tmp/main-approval",
          payload: null,
        },
      }),
    ]);

    expect(screen.getAllByText("Approval required")).toHaveLength(2);
    expect(screen.getAllByText(WORKER_APPROVAL_COMMAND)).toHaveLength(1);
    expect(screen.getByText("rm -rf /tmp/main-approval")).toBeVisible();
    expect(
      within(screen.getByTestId("agent-team-batch-card")).getByText(
        WORKER_APPROVAL_COMMAND,
      ),
    ).toBeVisible();
  });

  it("renders a lone worker-owned approval exactly once in the main timeline", () => {
    renderWorkspace([approval()]);

    expect(screen.getAllByText("Approval required")).toHaveLength(1);
    expect(screen.getAllByText(WORKER_APPROVAL_COMMAND)).toHaveLength(1);
  });

  it("keeps worker user_input_question approvals out of the sticky pending question panel", () => {
    renderWorkspace([
      approval({
        approval_id: "approval-worker-question",
        kind: "user_input_question",
        request: {
          tool_name: null,
          command: null,
          payload: {
            questions: [
              {
                id: "worker-scope",
                text: "Worker-only question?",
                required: true,
              },
            ],
          },
        },
      }),
    ]);

    expect(screen.queryByText("Worker-only question?")).toBeNull();
    expect(screen.queryByText("The agent has a question")).toBeNull();
  });

  it("keeps the worker-owned approval available when the worker panel opens", async () => {
    const user = userEvent.setup();
    renderWorkspace([approval()]);

    const row = screen.getByTestId(`agent-team-worker-${WORKER_ID}`);
    await user.click(
      within(row).getByTestId(`agent-team-worker-open-${WORKER_ID}`),
    );
    const panel = await screen.findByTestId("agent-team-worker-panel");
    const approvals = within(panel).getByTestId("agent-worker-approvals");
    expect(within(approvals).getByText("Approval required")).toBeVisible();
    expect(within(approvals).getByText(WORKER_APPROVAL_COMMAND)).toBeVisible();
    expect(screen.getAllByText("Approval required")).toHaveLength(1);
  });

  it("keeps the worker-owned approval in the worker card", () => {
    render(
      <I18nProvider>
        <AgentTeamWorkerRow
          worker={worker()}
          approvals={[approval()]}
          onCommand={vi.fn(async () => ({ ok: true }))}
        />
      </I18nProvider>,
    );

    expect(screen.getAllByText("Approval required")).toHaveLength(1);
    expect(screen.getByText(WORKER_APPROVAL_COMMAND)).toBeVisible();
  });

  it("renders the worker-owned approval once inside the worker panel", async () => {
    const onCommand = vi.fn(async () => ({ ok: true }));
    const onLoadTurns = vi.fn(async () => ({ turns: [], hot: null }));
    render(
      <I18nProvider>
        <AgentTeamWorkerPanel
          threadId={THREAD_ID}
          workerId={WORKER_ID}
          worker={worker()}
          turns={[]}
          approvals={[approval()]}
          onCommand={onCommand}
          onLoadTurns={onLoadTurns}
        />
      </I18nProvider>,
    );

    const approvals = await screen.findByTestId("agent-worker-approvals");
    expect(within(approvals).getByText("Approval required")).toBeVisible();
    expect(within(approvals).getByText(WORKER_APPROVAL_COMMAND)).toBeVisible();
    expect(screen.getAllByText("Approval required")).toHaveLength(1);
    await waitFor(() =>
      expect(onLoadTurns).toHaveBeenCalledWith(THREAD_ID, WORKER_ID),
    );
  });
});
