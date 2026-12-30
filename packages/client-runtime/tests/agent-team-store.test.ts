import type {
  AgentTeamAgentProfile,
  AgentTeamPlaybookDefinition,
  AgentTeamPlaybookRun,
  AgentTeamPlaybookStageState,
  AgentTeamPolicy,
  AgentTeamWorkerDecision,
  AgentTeamWorkerEvent,
  AgentTeamWorkerHotSnapshot,
  AgentTeamWorkerItem,
  AgentTeamWorkerSummary,
  AgentTeamWorkerTurn,
  EventEnvelope,
  HostDescriptor,
  Thread,
  ThreadArtifact,
  ThreadSubscribeResult,
  ToolCallProgress,
  TurnItem,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { HttpClient } from "../src/http-client";
import { agentTeamKeys, threadArtifactKeys } from "../src/queries";
import { RpcClient, type RpcSocket } from "../src/rpc-client";
import { createBraidStore } from "../src/store";

function thread(threadId: string, overrides: Partial<Thread> = {}): Thread {
  return {
    thread_id: threadId,
    project_id: "p1",
    workspace_id: "ws-1",
    title: threadId,
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "gpt-5",
    reasoning_effort: null,
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    queued_count: 0,
    last_event_seq: 0,
    updated_at: 1,
    ...overrides,
  };
}

function workerEvent(
  eventId: string,
  workerId: string,
  overrides: Partial<AgentTeamWorkerEvent> = {},
): AgentTeamWorkerEvent {
  return {
    event_id: eventId,
    worker_id: workerId,
    parent_thread_id: "t1",
    kind: "progress",
    summary: `event ${eventId}`,
    percent: null,
    payload: null,
    created_at: 100,
    ...overrides,
  };
}

function workerDecision(
  decisionId: string,
  workerId: string,
  overrides: Partial<AgentTeamWorkerDecision> = {},
): AgentTeamWorkerDecision {
  return {
    decision_id: decisionId,
    worker_id: workerId,
    parent_thread_id: "t1",
    turn_ordinal: 1,
    question: `question ${decisionId}`,
    options: ["yes", "no"],
    recommended_option: null,
    impact: null,
    status: "pending",
    answer_text: null,
    answered_by: null,
    created_at: 100,
    resolved_at: null,
    ...overrides,
  };
}

function worker(
  workerId: string,
  overrides: Partial<AgentTeamWorkerSummary> = {},
): AgentTeamWorkerSummary {
  return {
    worker_id: workerId,
    short_id: workerId.slice(-4),
    parent_thread_id: "t1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    agent_id: "scout",
    title: `Worker ${workerId}`,
    provider: "claude",
    provider_session_id: null,
    model: "claude-sonnet",
    reasoning_effort: "high",
    permission_policy: "read_only",
    isolation_mode: "shared_read",
    workspace_id: "ws-1",
    worktree_branch: null,
    worktree_merge_state: "none",
    merge_conflict: null,
    task_packet: {
      goal: "inspect the repo",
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
    turn_count: 0,
    last_sequence: 0,
    created_at: 100,
    started_at: 100,
    finished_at: null,
    parent_worker_id: null,
    depth: 1,
    auto_feedback: false,
    playbook_run_id: null,
    ...overrides,
  };
}

function workerItem(
  sequence: number,
  overrides: Partial<AgentTeamWorkerItem> = {},
): AgentTeamWorkerItem {
  return {
    worker_id: "w-1",
    sequence,
    kind: "assistant_text",
    text: `item ${sequence}`,
    tool_name: null,
    created_at: 100 + sequence,
    ...overrides,
  };
}

function workerTurn(
  turnId: string,
  overrides: Partial<AgentTeamWorkerTurn> = {},
): AgentTeamWorkerTurn {
  return {
    turn_id: turnId,
    worker_id: "w1",
    ordinal: 1,
    status: "running",
    user_message: { text: "do it", attachments: [] },
    items: [],
    tool_calls: [],
    usage: null,
    assistant_message: null,
    reasoning_summary: null,
    error_code: null,
    error_message: null,
    auth_required: false,
    created_at: 100,
    started_at: 100,
    finished_at: null,
    first_token_at: null,
    ...overrides,
  };
}

function hotSnapshot(
  workerId: string,
  turnId: string,
  deltaSeq: number,
  text: string,
  overrides: Partial<AgentTeamWorkerHotSnapshot> = {},
): AgentTeamWorkerHotSnapshot {
  return {
    worker_id: workerId,
    turn_id: turnId,
    delta_seq: deltaSeq,
    base_seq: 0,
    first_token_at: 100,
    text,
    reasoning: "",
    active_tools: [],
    items: null,
    approx_bytes: text.length,
    overflow_blob_sha256: null,
    overflow_truncated: false,
    ...overrides,
  };
}

function playbookRun(
  runId: string,
  overrides: Partial<AgentTeamPlaybookRun> = {},
): AgentTeamPlaybookRun {
  return {
    playbook_run_id: runId,
    thread_id: "t1",
    playbook_id: "feature-flow",
    status: "running",
    current_stage_index: 0,
    stages: [],
    review_round: 0,
    review_rounds_limit: 2,
    started_at: 100,
    updated_at: 100,
    completed_at: null,
    ...overrides,
  };
}

function artifact(
  artifactId: string,
  overrides: Partial<ThreadArtifact> = {},
): ThreadArtifact {
  return {
    artifact_id: artifactId,
    thread_id: "t1",
    path: `/tmp/${artifactId}.md`,
    title: `Artifact ${artifactId}`,
    kind: "report",
    source: "workspace",
    source_worker_id: null,
    pinned: false,
    created_at: 100,
    updated_at: 100,
    ...overrides,
  };
}

const policy: AgentTeamPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_limit: 2,
  auto_feedback_to_lead: true,
};

function snapshot(
  agentTeamWorkers: AgentTeamWorkerSummary[],
  agentTeamPolicy: AgentTeamPolicy | null = policy,
  threadId = "t1",
  overrides: Partial<ThreadSubscribeResult> = {},
): ThreadSubscribeResult {
  return {
    thread: thread(threadId),
    turns: [],
    queued_turns: [],
    approvals: [],
    committed_seq: 0,
    hot: null,
    action_approvals: [],
    attachments: [],
    subagents: [],
    activities: [],
    background_tasks: [],
    replay_truncated: false,
    turns_truncated: false,
    agent_team_workers: agentTeamWorkers,
    agent_team_policy: agentTeamPolicy,
    agent_team_playbook_runs: [],
    thread_artifacts: [],
    ...overrides,
  };
}

function event(seq: number, payload: EventEnvelope["event"]): EventEnvelope {
  return { seq, stream_id: "thread:t1", event: payload };
}

function toolCall(
  toolCallId: string,
  overrides: Partial<ToolCallProgress> = {},
): ToolCallProgress {
  return {
    tool_call_id: toolCallId,
    name: "bash",
    status: "running",
    output_preview: null,
    blob_sha256: null,
    category: "command",
    title: "bash",
    input: "ls",
    input_truncated: false,
    started_at: 100,
    finished_at: null,
    exit_code: null,
    metadata: null,
    ...overrides,
  };
}

describe("agent-team v5 client-runtime store", () => {
  it("merges snapshot Agent Workers, playbook runs, artifacts and policy", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([worker("w-2", { created_at: 200 })], policy, "t1", {
        agent_team_playbook_runs: [playbookRun("pb-1")],
        thread_artifacts: [artifact("a-1")],
      }),
    );
    store.applySnapshot(
      "h",
      "t1",
      snapshot(
        [
          worker("w-1", { created_at: 100 }),
          worker("w-2", { created_at: 200, status: "completed" }),
        ],
        { ...policy, max_concurrency: 6 },
        "t1",
        {
          agent_team_playbook_runs: [
            playbookRun("pb-1", { status: "waiting_gate", updated_at: 200 }),
          ],
          thread_artifacts: [
            artifact("a-1", { pinned: true, updated_at: 200 }),
          ],
        },
      ),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamWorkers.t1?.map((entry) => entry.worker_id)).toEqual([
      "w-1",
      "w-2",
    ]);
    expect(host.agentTeamWorkers.t1?.[1]?.status).toBe("completed");
    expect(host.agentTeamPolicyByThread.t1?.max_concurrency).toBe(6);
    expect(host.playbookRuns.t1?.[0]?.status).toBe("waiting_gate");
    expect(host.threadArtifacts.t1?.[0]?.pinned).toBe(true);
  });

  it("preserves thread team_mode across snapshots, live events and HTTP merges", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([], policy, "t1", {
        thread: thread("t1", { team_mode: "orchestrator" }),
      }),
    );
    let host = store.getState().hosts.h;
    expect(
      host.threads.find((entry) => entry.thread_id === "t1")?.team_mode,
    ).toBe("orchestrator");

    store.applyEvent(
      "h",
      event(1, {
        type: "thread_updated",
        thread: thread("t1", {
          team_mode: "standard",
          last_event_seq: 2,
          updated_at: 10,
        }),
      }),
    );
    host = store.getState().hosts.h;
    expect(
      host.threads.find((entry) => entry.thread_id === "t1")?.team_mode,
    ).toBe("standard");

    store.setThreads("h", "p1", [
      thread("t2", {
        team_mode: "orchestrator",
        last_event_seq: 1,
        updated_at: 5,
      }),
    ]);
    host = store.getState().hosts.h;
    expect(
      host.threads.find((entry) => entry.thread_id === "t2")?.team_mode,
    ).toBe("orchestrator");

    store.applyEvent(
      "h",
      event(2, {
        type: "thread_updated",
        thread: thread("t2", {
          team_mode: "standard",
          last_event_seq: 4,
          updated_at: 10,
        }),
      }),
    );
    // A stale HTTP row never regresses the live team mode.
    store.setThreads("h", "p1", [
      thread("t2", {
        team_mode: "orchestrator",
        last_event_seq: 1,
        updated_at: 5,
      }),
    ]);
    host = store.getState().hosts.h;
    expect(
      host.threads.find((entry) => entry.thread_id === "t2")?.team_mode,
    ).toBe("standard");

    // Legacy fixtures without team_mode stay readable as undefined.
    store.setThreads("h", "p1", [thread("t3")]);
    host = store.getState().hosts.h;
    expect(
      host.threads.find((entry) => entry.thread_id === "t3")?.team_mode,
    ).toBeUndefined();
  });

  it("preserves worker direction, stage and progress fields across snapshot and live updates", () => {
    const store = createBraidStore();
    const pending = workerDecision("d-1", "w-1", { created_at: 120 });
    store.applySnapshot(
      "h",
      "t1",
      snapshot([
        worker("w-1", {
          status: "waiting_decision",
          direction: "implement the API",
          stage_id: "stage-1",
          latest_progress: "halfway",
          progress_updated_at: 150,
          pending_decision: pending,
        }),
      ]),
    );
    let saved = store.getState().hosts.h.agentTeamWorkers.t1?.[0];
    expect(saved).toMatchObject({
      status: "waiting_decision",
      direction: "implement the API",
      stage_id: "stage-1",
      latest_progress: "halfway",
      progress_updated_at: 150,
      pending_decision: pending,
    });

    // A live update that omits the new optional projections keeps them.
    store.applyEvent(
      "h",
      event(1, {
        type: "agent_team_worker_updated",
        worker: worker("w-1", {
          status: "waiting_decision",
          latest_progress: "almost done",
          progress_updated_at: 200,
        }),
      }),
    );
    saved = store.getState().hosts.h.agentTeamWorkers.t1?.[0];
    expect(saved?.direction).toBe("implement the API");
    expect(saved?.stage_id).toBe("stage-1");
    expect(saved?.latest_progress).toBe("almost done");
    expect(saved?.progress_updated_at).toBe(200);
    expect(saved?.pending_decision).toEqual(pending);

    // An explicit host null clears the pending decision and direction.
    store.applyEvent(
      "h",
      event(2, {
        type: "agent_team_worker_updated",
        worker: worker("w-1", {
          status: "running",
          pending_decision: null,
          direction: null,
        }),
      }),
    );
    saved = store.getState().hosts.h.agentTeamWorkers.t1?.[0];
    expect(saved?.pending_decision).toBeNull();
    expect(saved?.direction).toBeNull();
    expect(saved?.stage_id).toBe("stage-1");
  });

  it("preserves playbook stage worker ids, plan artifact and rework count", () => {
    const store = createBraidStore();
    const stage: AgentTeamPlaybookStageState = {
      stage_id: "stage-1",
      status: "active",
      worker_id: "w-1",
      worker_ids: ["w-1", "w-2"],
      plan_artifact_id: "a-plan",
      rework_count: 2,
      started_at: 100,
      completed_at: null,
    };
    store.applySnapshot(
      "h",
      "t1",
      snapshot([], policy, "t1", {
        agent_team_playbook_runs: [playbookRun("pb-1", { stages: [stage] })],
      }),
    );
    let savedStage = store.getState().hosts.h.playbookRuns.t1?.[0]?.stages[0];
    expect(savedStage).toMatchObject({
      worker_ids: ["w-1", "w-2"],
      plan_artifact_id: "a-plan",
      rework_count: 2,
    });

    const updatedStage: AgentTeamPlaybookStageState = {
      ...stage,
      status: "waiting_gate",
      worker_ids: ["w-1", "w-2", "w-3"],
      rework_count: 3,
    };
    store.applyEvent(
      "h",
      event(1, {
        type: "agent_team_playbook_run_updated",
        run: playbookRun("pb-1", {
          status: "waiting_gate",
          updated_at: 200,
          stages: [updatedStage],
        }),
      }),
    );
    savedStage = store.getState().hosts.h.playbookRuns.t1?.[0]?.stages[0];
    expect(savedStage).toMatchObject({
      status: "waiting_gate",
      worker_ids: ["w-1", "w-2", "w-3"],
      plan_artifact_id: "a-plan",
      rework_count: 3,
    });
  });

  it("merges worker events and decisions with dedupe and cleans them on thread delete", () => {
    const store = createBraidStore();
    store.applySnapshot("h", "t1", snapshot([]));
    store.applyAgentTeamWorkerEvents("h", {
      events: [
        workerEvent("e-2", "w-1", { created_at: 200 }),
        workerEvent("e-1", "w-1", { created_at: 100 }),
      ],
      decisions: [
        workerDecision("d-2", "w-1", { created_at: 200 }),
        workerDecision("d-1", "w-1", { created_at: 100 }),
      ],
    });
    store.applyAgentTeamWorkerEvents("h", {
      events: [
        workerEvent("e-1", "w-1", { created_at: 100, summary: "replayed" }),
        workerEvent("e-3", "w-1", { created_at: 300 }),
        workerEvent("e-w2", "w-2", {
          parent_thread_id: "t1",
          created_at: 150,
        }),
      ],
      decisions: [
        workerDecision("d-1", "w-1", {
          created_at: 100,
          status: "answered_by_user",
          answer_text: "yes",
        }),
        workerDecision("d-3", "w-1", { created_at: 300 }),
      ],
    });
    let host = store.getState().hosts.h;
    expect(
      host.agentTeamWorkerEvents?.["w-1"]?.map((entry) => entry.event_id),
    ).toEqual(["e-1", "e-2", "e-3"]);
    expect(host.agentTeamWorkerEvents?.["w-1"]).toHaveLength(3);
    expect(host.agentTeamWorkerEvents?.["w-2"]).toHaveLength(1);
    expect(
      host.agentTeamWorkerDecisions?.["w-1"]?.map((entry) => entry.decision_id),
    ).toEqual(["d-1", "d-2", "d-3"]);
    expect(host.agentTeamWorkerDecisions?.["w-1"]?.[0]).toMatchObject({
      status: "answered_by_user",
      answer_text: "yes",
    });

    store.applyEvent(
      "h",
      event(2, { type: "thread_deleted", thread_id: "t1" }),
    );
    host = store.getState().hosts.h;
    expect(host.agentTeamWorkerEvents?.["w-1"]).toBeUndefined();
    expect(host.agentTeamWorkerEvents?.["w-2"]).toBeUndefined();
    expect(host.agentTeamWorkerDecisions?.["w-1"]).toBeUndefined();
  });

  it("replaces snapshot workers authoritatively and drops stale projections", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([worker("w-1"), worker("w-2", { created_at: 200 })]),
    );
    store.applyAgentTeamWorkerHistory("h", {
      worker_id: "w-1",
      items: [workerItem(1, { worker_id: "w-1" })],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyAgentTeamWorkerHistory("h", {
      worker_id: "w-2",
      items: [workerItem(1, { worker_id: "w-2" })],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyAgentTeamWorkerTurns("h", {
      worker_id: "w-1",
      turns: [workerTurn("turn-1", { worker_id: "w-1" })],
      hot: null,
    });
    store.applyAgentTeamWorkerTurns("h", {
      worker_id: "w-2",
      turns: [workerTurn("turn-2", { worker_id: "w-2" })],
      hot: hotSnapshot("w-2", "turn-2", 1, "live"),
    });
    store.applyAgentTeamWorkerEvents("h", {
      events: [
        workerEvent("e-1", "w-1", { created_at: 100 }),
        workerEvent("e-2", "w-2", { created_at: 100 }),
      ],
      decisions: [workerDecision("d-1", "w-1", { created_at: 100 })],
    });
    store.applySnapshot(
      "h",
      "t1",
      snapshot([worker("w-2", { created_at: 200, status: "completed" })]),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamWorkers.t1?.map((entry) => entry.worker_id)).toEqual([
      "w-2",
    ]);
    expect(host.workerItems["w-1"]).toBeUndefined();
    expect(host.workerItems["w-2"]).toHaveLength(1);
    expect(host.workerTurns["w-1"]).toBeUndefined();
    expect(host.workerTurns["w-2"]).toHaveLength(1);
    expect(host.workerHotSnapshots["w-1"]).toBeUndefined();
    expect(host.workerHotSnapshots["w-2"]?.text).toBe("live");
    expect(host.agentTeamWorkerEvents?.["w-1"]).toBeUndefined();
    expect(host.agentTeamWorkerEvents?.["w-2"]).toHaveLength(1);
    expect(host.agentTeamWorkerDecisions?.["w-1"]).toBeUndefined();
  });

  it("folds worker, item, guardrail, playbook, artifact and policy events", () => {
    const store = createBraidStore();
    store.applySnapshot("h", "t1", snapshot([]));
    store.applyEvent(
      "h",
      event(1, {
        type: "agent_team_worker_updated",
        worker: worker("w-1"),
      }),
    );
    store.applyEvent(
      "h",
      event(2, {
        type: "agent_team_worker_item_appended",
        item: workerItem(2, { text: "second" }),
      }),
    );
    store.applyEvent(
      "h",
      event(3, {
        type: "agent_team_worker_item_appended",
        item: workerItem(1, { text: "first" }),
      }),
    );
    // A replayed item sequence stays a single row.
    store.applyEvent(
      "h",
      event(4, {
        type: "agent_team_worker_item_appended",
        item: workerItem(1, { text: "duplicate" }),
      }),
    );
    store.applyEvent(
      "h",
      event(5, {
        type: "agent_team_worker_item_appended",
        item: workerItem(3, {
          kind: "guardrail_blocked",
          text: "Blocked by read-only guardrail: write outside scope",
          tool_name: "Bash",
        }),
      }),
    );
    store.applyEvent(
      "h",
      event(6, {
        type: "agent_team_guardrail_blocked",
        worker_id: "w-1",
        reason: "read_only_guardrail",
        detail: "write outside scope",
      }),
    );
    store.applyEvent(
      "h",
      event(7, {
        type: "agent_team_worker_updated",
        worker: worker("w-1", {
          status: "completed",
          result_summary: "done",
        }),
      }),
    );
    store.applyEvent(
      "h",
      event(8, {
        type: "agent_team_policy_updated",
        policy: { ...policy, max_concurrency: 5 },
      }),
    );
    store.applyEvent(
      "h",
      event(9, {
        type: "agent_team_playbook_run_updated",
        run: playbookRun("pb-1"),
      }),
    );
    store.applyEvent(
      "h",
      event(10, {
        type: "thread_artifact_updated",
        artifact: artifact("a-1"),
      }),
    );
    store.applyEvent(
      "h",
      event(11, {
        type: "thread_artifact_updated",
        artifact: artifact("a-1", { pinned: true, updated_at: 200 }),
      }),
    );
    store.applyEvent(
      "h",
      event(12, {
        type: "thread_artifact_updated",
        artifact: artifact("a-2", { created_at: 200 }),
      }),
    );
    store.applyEvent(
      "h",
      event(13, {
        type: "thread_artifact_deleted",
        thread_id: "t1",
        artifact_id: "a-1",
      }),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamWorkers.t1?.[0]?.status).toBe("completed");
    expect(host.agentTeamWorkers.t1?.[0]?.result_summary).toBe("done");
    const items = host.workerItems["w-1"] ?? [];
    expect(items.map((entry) => entry.sequence)).toEqual([1, 2, 3]);
    expect(items[0]?.text).toBe("first");
    expect(items[2]).toMatchObject({
      kind: "guardrail_blocked",
      text: "Blocked by read-only guardrail: write outside scope",
    });
    expect(
      items.filter((entry) => entry.kind === "guardrail_blocked"),
    ).toHaveLength(1);
    expect(host.agentTeamPolicy).toEqual({ ...policy, max_concurrency: 5 });
    expect(host.agentTeamPolicyByThread.t1).toEqual({
      ...policy,
      max_concurrency: 5,
    });
    expect(host.playbookRuns.t1?.[0]?.playbook_run_id).toBe("pb-1");
    expect(host.threadArtifacts.t1?.map((entry) => entry.artifact_id)).toEqual([
      "a-2",
    ]);
  });

  it("syncs the global policy event to every cached thread policy", () => {
    const store = createBraidStore();
    store.applySnapshot("h", "t1", snapshot([], policy, "t1"));
    store.applySnapshot("h", "t2", snapshot([], policy, "t2"));
    const next = {
      ...policy,
      max_concurrency: 7,
      auto_feedback_to_lead: false,
    };
    store.applyEvent(
      "h",
      event(1, { type: "agent_team_policy_updated", policy: next }),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamPolicy).toEqual(next);
    expect(host.agentTeamPolicyByThread.t1).toEqual(next);
    expect(host.agentTeamPolicyByThread.t2).toEqual(next);
  });

  it("merges structured worker turns and live deltas into the hot snapshot", () => {
    const store = createBraidStore();
    store.applyAgentTeamWorkerTurns("h", {
      worker_id: "w-1",
      turns: [
        workerTurn("turn-2", {
          worker_id: "w-1",
          ordinal: 2,
          created_at: 200,
        }),
        workerTurn("turn-1", { worker_id: "w-1", ordinal: 1 }),
      ],
      hot: hotSnapshot("w-1", "turn-2", 2, "hel"),
    });
    let host = store.getState().hosts.h;
    expect(host.workerTurns["w-1"]?.map((entry) => entry.turn_id)).toEqual([
      "turn-1",
      "turn-2",
    ]);
    expect(host.workerHotSnapshots["w-1"]?.text).toBe("hel");

    const textItem: TurnItem = {
      item_id: "item-1",
      ordinal: 3,
      kind: "assistant_text",
      segment_id: "s-2",
      text: "extra",
      tool_call_id: null,
      approval_id: null,
      subagent_id: null,
      payload: null,
      created_at: 110,
      finished_at: 110,
    };
    store.applyEvents("h", [
      event(1, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-2",
          delta_seq: 3,
          kind: "text",
          segment_id: "s-1",
          text_delta: "lo",
          reasoning_delta: null,
          item: null,
          tool: null,
          status: null,
          done: false,
        },
      }),
      event(2, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-2",
          delta_seq: 4,
          kind: "reasoning",
          segment_id: "r-1",
          text_delta: null,
          reasoning_delta: "think",
          item: null,
          tool: null,
          status: null,
          done: false,
        },
      }),
      event(3, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-2",
          delta_seq: 5,
          kind: "tool",
          segment_id: null,
          text_delta: null,
          reasoning_delta: null,
          item: null,
          tool: toolCall("tc-1"),
          status: null,
          done: false,
        },
      }),
      // A replayed delta sequence is ignored.
      event(4, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-2",
          delta_seq: 4,
          kind: "reasoning",
          segment_id: "r-1",
          text_delta: null,
          reasoning_delta: "duplicate",
          item: null,
          tool: null,
          status: null,
          done: false,
        },
      }),
      event(5, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-2",
          delta_seq: 6,
          kind: "item",
          segment_id: null,
          text_delta: null,
          reasoning_delta: null,
          item: textItem,
          tool: null,
          status: null,
          done: false,
        },
      }),
    ]);
    host = store.getState().hosts.h;
    const hot = host.workerHotSnapshots["w-1"];
    expect(hot?.delta_seq).toBe(6);
    expect(hot?.text).toBe("hello");
    expect(hot?.reasoning).toBe("think");
    expect(hot?.active_tools.map((entry) => entry.tool_call_id)).toEqual([
      "tc-1",
    ]);
    expect(
      hot?.items?.some(
        (entry) => entry.kind === "tool_call" && entry.tool_call_id === "tc-1",
      ),
    ).toBe(true);
    expect(hot?.items?.some((entry) => entry.item_id === "item-1")).toBe(true);
    expect(hot?.first_token_at).not.toBeNull();

    // A stale hot snapshot replay never regresses a newer delta sequence.
    store.applyEvent(
      "h",
      event(6, {
        type: "agent_team_worker_hot_snapshot",
        snapshot: hotSnapshot("w-1", "turn-2", 1, "old"),
      }),
    );
    expect(store.getState().hosts.h.workerHotSnapshots["w-1"]?.text).toBe(
      "hello",
    );
    store.applyEvent(
      "h",
      event(7, {
        type: "agent_team_worker_hot_snapshot",
        snapshot: hotSnapshot("w-1", "turn-2", 10, "authoritative"),
      }),
    );
    expect(store.getState().hosts.h.workerHotSnapshots["w-1"]?.text).toBe(
      "authoritative",
    );

    // A terminal turn update upserts the turn and clears its hot snapshot.
    store.applyEvent(
      "h",
      event(8, {
        type: "agent_team_worker_turn_updated",
        turn: workerTurn("turn-2", {
          worker_id: "w-1",
          ordinal: 2,
          status: "completed",
          created_at: 200,
        }),
      }),
    );
    host = store.getState().hosts.h;
    expect(host.workerHotSnapshots["w-1"]).toBeUndefined();
    expect(host.workerTurns["w-1"]?.[1]?.status).toBe("completed");
  });

  it("clears the worker hot snapshot on a terminal delta status", () => {
    const store = createBraidStore();
    store.applyEvent(
      "h",
      event(1, {
        type: "agent_team_worker_hot_snapshot",
        snapshot: hotSnapshot("w-1", "turn-1", 1, "stream"),
      }),
    );
    store.applyEvent(
      "h",
      event(2, {
        type: "agent_team_worker_turn_delta",
        delta: {
          worker_id: "w-1",
          turn_id: "turn-1",
          delta_seq: 2,
          kind: "status",
          segment_id: null,
          text_delta: null,
          reasoning_delta: null,
          item: null,
          tool: null,
          status: "completed",
          done: true,
        },
      }),
    );
    expect(store.getState().hosts.h.workerHotSnapshots["w-1"]).toBeUndefined();
  });

  it("cleans agent-team and artifact slices on thread deletion and LRU eviction", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([worker("w-1", { parent_thread_id: "t1" })], policy, "t1", {
        agent_team_playbook_runs: [playbookRun("pb-1", { thread_id: "t1" })],
        thread_artifacts: [artifact("a-1", { thread_id: "t1" })],
      }),
    );
    store.applyAgentTeamWorkerHistory("h", {
      worker_id: "w-1",
      items: [workerItem(1)],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyAgentTeamWorkerTurns("h", {
      worker_id: "w-1",
      turns: [workerTurn("turn-1")],
      hot: hotSnapshot("w-1", "turn-1", 1, "live"),
    });
    store.applyAgentTeamWorkerEvents("h", {
      events: [workerEvent("e-1", "w-1", { parent_thread_id: "t1" })],
      decisions: [workerDecision("d-1", "w-1", { parent_thread_id: "t1" })],
    });
    store.applyEvent(
      "h",
      event(2, { type: "thread_deleted", thread_id: "t1" }),
    );
    let host = store.getState().hosts.h;
    expect(host.agentTeamWorkers.t1).toBeUndefined();
    expect(host.workerItems["w-1"]).toBeUndefined();
    expect(host.workerTurns["w-1"]).toBeUndefined();
    expect(host.workerHotSnapshots["w-1"]).toBeUndefined();
    expect(host.agentTeamWorkerEvents?.["w-1"]).toBeUndefined();
    expect(host.agentTeamWorkerDecisions?.["w-1"]).toBeUndefined();
    expect(host.agentTeamPolicyByThread.t1).toBeUndefined();
    expect(host.playbookRuns.t1).toBeUndefined();
    expect(host.threadArtifacts.t1).toBeUndefined();
    expect(host.agentTeamWorkerEvents).toEqual({});

    const ids = Array.from({ length: 14 }, (_, index) => `t${index + 1}`);
    for (const id of ids) {
      store.applySnapshot(
        "h",
        id,
        snapshot([worker(`w-${id}`, { parent_thread_id: id })], policy, id, {
          agent_team_playbook_runs: [
            playbookRun(`pb-${id}`, { thread_id: id }),
          ],
          thread_artifacts: [artifact(`a-${id}`, { thread_id: id })],
        }),
      );
      store.applyAgentTeamWorkerHistory("h", {
        worker_id: `w-${id}`,
        items: [workerItem(1, { worker_id: `w-${id}` })],
        has_more: false,
        next_after_sequence: 1,
      });
      store.applyAgentTeamWorkerTurns("h", {
        worker_id: `w-${id}`,
        turns: [workerTurn(`turn-${id}`, { worker_id: `w-${id}` })],
        hot: hotSnapshot(`w-${id}`, `turn-${id}`, 1, "live"),
      });
      store.applyAgentTeamWorkerEvents("h", {
        events: [
          workerEvent(`e-${id}`, `w-${id}`, {
            parent_thread_id: id,
            created_at: 100,
          }),
        ],
        decisions: [
          workerDecision(`d-${id}`, `w-${id}`, {
            parent_thread_id: id,
            created_at: 100,
          }),
        ],
      });
      store.touchThread("h", id);
    }
    host = store.getState().hosts.h;
    expect(host.agentTeamWorkers.t1).toBeUndefined();
    expect(host.workerItems["w-t1"]).toBeUndefined();
    expect(host.workerTurns["w-t1"]).toBeUndefined();
    expect(host.workerHotSnapshots["w-t1"]).toBeUndefined();
    expect(host.agentTeamWorkerEvents?.["w-t1"]).toBeUndefined();
    expect(host.agentTeamWorkerDecisions?.["w-t1"]).toBeUndefined();
    expect(host.agentTeamPolicyByThread.t1).toBeUndefined();
    expect(host.playbookRuns.t1).toBeUndefined();
    expect(host.threadArtifacts.t1).toBeUndefined();
    expect(host.agentTeamWorkers.t2).toBeUndefined();
    expect(host.agentTeamWorkerEvents?.["w-t2"]).toBeUndefined();
    expect(host.agentTeamWorkerDecisions?.["w-t2"]).toBeUndefined();
    expect(host.agentTeamWorkers.t3).toHaveLength(1);
    expect(host.workerItems["w-t3"]).toHaveLength(1);
    expect(host.workerTurns["w-t3"]).toHaveLength(1);
    expect(host.workerHotSnapshots["w-t3"]?.text).toBe("live");
    expect(host.agentTeamWorkerEvents?.["w-t3"]).toHaveLength(1);
    expect(host.agentTeamWorkerDecisions?.["w-t3"]).toHaveLength(1);
    expect(host.agentTeamPolicyByThread.t3).toEqual(policy);
    expect(host.playbookRuns.t3).toHaveLength(1);
    expect(host.threadArtifacts.t3).toHaveLength(1);
  });

  it("merges paginated worker history items into the worker slice", () => {
    const store = createBraidStore();
    store.applyAgentTeamWorkerHistory("h", {
      worker_id: "w-1",
      items: [workerItem(2), workerItem(1)],
      has_more: false,
      next_after_sequence: 2,
    });
    store.applyAgentTeamWorkerHistory("h", {
      worker_id: "w-1",
      items: [workerItem(2, { text: "updated?" }), workerItem(3)],
      has_more: false,
      next_after_sequence: 3,
    });
    const items = store.getState().hosts.h.workerItems["w-1"] ?? [];
    expect(items.map((entry) => entry.sequence)).toEqual([1, 2, 3]);
    expect(items[1]?.text).toBe("item 2");
  });

  it("exposes agent_team and thread artifact query keys and HTTP reads", async () => {
    const calls: Array<{ url: string; method: string; body?: unknown }> = [];
    const agent = {
      agent_id: "scout",
      display_name: "Scout",
    } as AgentTeamAgentProfile;
    const playbook = {
      playbook_id: "feature-flow",
      display_name: "Feature Flow",
    } as AgentTeamPlaybookDefinition;
    const stored = artifact("a-1");
    const pinned = artifact("a-1", { pinned: true, updated_at: 200 });
    const http = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({
          url,
          method: init?.method ?? "GET",
          body: init?.body ? JSON.parse(String(init.body)) : undefined,
        });
        if (url.endsWith("/api/agent_team/agents")) {
          return new Response(JSON.stringify({ agents: [agent] }), {
            status: 200,
          });
        }
        if (url.endsWith("/api/agent_team/playbooks")) {
          return new Response(JSON.stringify({ playbooks: [playbook] }), {
            status: 200,
          });
        }
        if (url.endsWith("/api/agent-team-workers")) {
          return new Response(
            JSON.stringify({
              workers: [worker("w-1"), worker("w-2", { status: "completed" })],
            }),
            { status: 200 },
          );
        }
        if (url.includes("/agent-team-workers/w-1/diff")) {
          return new Response(
            JSON.stringify({ files: [], patches: [], has_more: false }),
            { status: 200 },
          );
        }
        if (url.includes("/artifacts") && init?.method === "DELETE") {
          return new Response(null, { status: 204 });
        }
        if (url.includes("/artifacts") && init?.method === "PATCH") {
          return new Response(JSON.stringify(pinned), { status: 200 });
        }
        if (url.includes("/artifacts") && init?.method === "POST") {
          return new Response(JSON.stringify(stored), { status: 200 });
        }
        if (url.includes("/artifacts")) {
          return new Response(JSON.stringify({ artifacts: [stored] }), {
            status: 200,
          });
        }
        if (url.includes("/api/usage")) {
          return new Response(
            JSON.stringify({
              days: 7,
              totals: {
                input_tokens: 10,
                output_tokens: 5,
                total_tokens: 15,
                cost_usd: 0.1,
              },
              sources: [
                {
                  source: "agent_team",
                  usage: {
                    input_tokens: 10,
                    output_tokens: 5,
                    total_tokens: 15,
                    cost_usd: 0.1,
                  },
                  cost: {
                    reported_usd: 0.1,
                    reported_turns: 1,
                    missing_turns: 0,
                  },
                },
              ],
              by_agent: [
                {
                  key: "scout",
                  usage: {
                    input_tokens: 10,
                    output_tokens: 5,
                    total_tokens: 15,
                    cost_usd: 0.1,
                  },
                  cost: {
                    reported_usd: 0.1,
                    reported_turns: 1,
                    missing_turns: 0,
                  },
                },
              ],
              providers: [],
              models: [],
              projects: [],
              cost: { reported_usd: 0.1, reported_turns: 1, missing_turns: 0 },
              daily: [],
              weekly: [],
            }),
            { status: 200 },
          );
        }
        throw new Error(`unexpected url ${url}`);
      }) as typeof fetch,
    });
    // Detached methods keep their client binding.
    const listAgents = http.listAgentTeamAgents;
    const agents = await listAgents();
    expect(agents).toHaveLength(1);
    expect(calls[0]).toEqual({
      url: "https://host.example/api/agent_team/agents",
      method: "GET",
      body: undefined,
    });
    const playbooks = await http.listAgentTeamPlaybooks();
    expect(playbooks).toHaveLength(1);
    expect(calls[1]?.url).toBe("https://host.example/api/agent_team/playbooks");
    const diff = await http.getAgentTeamWorkerDiff("t1", "w-1");
    expect(diff.has_more).toBe(false);
    expect(calls[2]?.url).toBe(
      "https://host.example/api/threads/t1/agent-team-workers/w-1/diff",
    );
    const artifacts = await http.listThreadArtifacts("t1");
    expect(artifacts).toHaveLength(1);
    expect(calls[3]?.url).toBe("https://host.example/api/threads/t1/artifacts");
    const created = await http.upsertThreadArtifact("t1", {
      path: "/tmp/a.md",
      title: "A",
      kind: "report",
      source: "workspace",
      source_worker_id: null,
      pinned: false,
    });
    expect(created.artifact_id).toBe("a-1");
    expect(calls[4]).toMatchObject({
      url: "https://host.example/api/threads/t1/artifacts",
      method: "POST",
      body: {
        path: "/tmp/a.md",
        title: "A",
        kind: "report",
        source: "workspace",
        source_worker_id: null,
        pinned: false,
      },
    });
    const updated = await http.setThreadArtifactPinned("t1", "a-1", true);
    expect(updated.pinned).toBe(true);
    expect(calls[5]).toMatchObject({
      url: "https://host.example/api/threads/t1/artifacts/a-1",
      method: "PATCH",
      body: { pinned: true },
    });
    await http.deleteThreadArtifact("t1", "a-1");
    expect(calls[6]).toMatchObject({
      url: "https://host.example/api/threads/t1/artifacts/a-1",
      method: "DELETE",
    });
    const usage = await http.getUsage(7);
    expect(usage.sources[0]?.source).toBe("agent_team");
    expect(usage.by_agent[0]?.key).toBe("scout");
    const workers = await http.listAgentTeamWorkers();
    expect(workers.map((entry) => entry.worker_id)).toEqual(["w-1", "w-2"]);
    expect(calls.at(-1)).toMatchObject({
      url: "https://host.example/api/agent-team-workers",
      method: "GET",
    });

    expect(agentTeamKeys.agents("h").queryKey).toEqual([
      "h",
      "agent_team",
      "agents",
    ]);
    expect(agentTeamKeys.playbooks("h").queryKey).toEqual([
      "h",
      "agent_team",
      "playbooks",
    ]);
    expect(agentTeamKeys.workerDiff("h", "t1", "w-1").queryKey).toEqual([
      "h",
      "agent_team",
      "worker-diff",
      "t1",
      "w-1",
    ]);
    expect(agentTeamKeys.workerEvents("h", "t1", "w-1")).toEqual([
      "h",
      "agent_team",
      "worker-events",
      "t1",
      "w-1",
    ]);
    expect(agentTeamKeys.workerEvents("h", "t1")).toEqual([
      "h",
      "agent_team",
      "worker-events",
      "t1",
      "*",
    ]);
    expect(threadArtifactKeys.list("h", "t1").queryKey).toEqual([
      "h",
      "thread_artifact",
      "list",
      "t1",
    ]);
  });

  it("sends every v5 agent-team and artifact RPC method with its wire name", async () => {
    const frames: Array<{ method: string; params: Record<string, unknown> }> =
      [];
    const descriptor: HostDescriptor = {
      host_id: "hostA",
      display_name: "Host A",
      kind: "local_embedded",
      os: "macos",
      arch: "aarch64",
      server_version: "1",
      protocol_version: 5,
      min_compatible_protocol: 5,
      available_providers: [],
      capabilities: {
        supports_pty: true,
        supports_paginated_diff: true,
        supports_attachments: true,
        max_attachment_bytes: 1000,
      } as HostDescriptor["capabilities"],
    };
    let socket: RpcSocket | undefined;
    const makeSocket = (): RpcSocket => {
      const created: RpcSocket = {
        readyState: 0,
        send(data: string) {
          const frame = JSON.parse(data) as {
            id: number;
            method: string;
            params?: Record<string, unknown>;
          };
          if (frame.method === "session.hello") {
            queueMicrotask(() => {
              created.onmessage?.(
                JSON.stringify({
                  jsonrpc: "2.0",
                  id: frame.id,
                  result: { host: descriptor, session_id: "s1" },
                }),
              );
            });
            return;
          }
          frames.push({
            method: frame.method,
            params: frame.params ?? {},
          });
          queueMicrotask(() => {
            created.onmessage?.(
              JSON.stringify({
                jsonrpc: "2.0",
                id: frame.id,
                result: { ok: true },
              }),
            );
          });
        },
        close() {},
      };
      socket = created;
      queueMicrotask(() => {
        created.readyState = 1;
        created.onopen?.();
      });
      return created;
    };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
    await client.connect();
    expect(socket?.readyState).toBe(1);
    await client.agentTeamAgentList();
    await client.agentTeamAgentUpsert({
      input: { agent_id: "custom" },
    });
    await client.agentTeamAgentReset({});
    await client.agentTeamAgentDelete({ agent_id: "custom" });
    await client.agentTeamAgentPreviewPrompt({
      agent_id: "scout",
      system_prompt_override: "Custom prompt",
    });
    await client.agentTeamWorkerSpawn({
      thread_id: "t1",
      trigger_source: "user_mention",
      targets: [
        {
          provider: "claude",
          task_packet: {
            goal: "go",
            read_scope: [],
            write_scope: [],
            anchor_refs: [],
            verify_commands: [],
            upstream_worker_ids: [],
            parent_context_mode: "none",
            artifact_refs: [],
            attachment_ids: [],
          },
        },
      ],
    });
    await client.agentTeamWorkerHistory({
      thread_id: "t1",
      worker_id: "w1",
      after_sequence: 0,
    });
    await client.agentTeamWorkerTurns({
      thread_id: "t1",
      worker_id: "w1",
    });
    await client.agentTeamWorkerSteer({
      thread_id: "t1",
      worker_id: "w1",
      text: "steer",
    });
    await client.agentTeamWorkerFollowup({
      thread_id: "t1",
      worker_id: "w1",
      text: "follow",
    });
    await client.agentTeamWorkerCancel({ thread_id: "t1", worker_id: "w1" });
    await client.agentTeamWorkerRetry({ thread_id: "t1", worker_id: "w1" });
    await client.agentTeamWorkerHandoff({ thread_id: "t1", worker_id: "w1" });
    await client.agentTeamWorktreeMerge({ thread_id: "t1", worker_id: "w1" });
    await client.agentTeamWorktreeDiscard({ thread_id: "t1", worker_id: "w1" });
    await client.agentTeamPolicyUpdate({
      max_concurrency: 2,
      auto_feedback_to_lead: false,
    });
    await client.agentTeamPlaybookList();
    await client.agentTeamPlaybookRunList({ thread_id: "t1" });
    await client.agentTeamPlaybookRunStart({
      thread_id: "t1",
      playbook_id: "feature-flow",
    });
    await client.agentTeamPlaybookRunAdvance({
      thread_id: "t1",
      playbook_run_id: "pb-1",
    });
    await client.agentTeamPlaybookRunCancel({
      thread_id: "t1",
      playbook_run_id: "pb-1",
    });
    await client.threadArtifactList("t1");
    await client.threadArtifactUpsert({
      thread_id: "t1",
      path: "/tmp/a.md",
      title: "A",
      kind: "report",
      source: "workspace",
      pinned: true,
    });
    await client.threadArtifactSetPinned({
      thread_id: "t1",
      artifact_id: "a-1",
      pinned: false,
    });
    await client.threadArtifactDelete({
      thread_id: "t1",
      artifact_id: "a-1",
    });
    await client.threadPromoteToOrchestrator({
      thread_id: "t1",
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "high",
      message: "orchestrate",
      start_workflow: true,
    });
    await client.threadPromoteToOrchestrator({ thread_id: "t2" });
    await client.threadSetTeamMode({
      thread_id: "t1",
      mode: "standard",
    });
    await client.agentTeamWorkerReplyDecision({
      thread_id: "t1",
      worker_id: "w1",
      decision_id: "d-1",
      text: "use option A",
    });
    await client.agentTeamWorkerReplyDecision({
      thread_id: "t1",
      worker_id: "w1",
      text: "no decision id",
    });
    await client.agentTeamWorkerListEvents({ thread_id: "t1" });
    expect(frames.map((frame) => frame.method)).toEqual([
      "agent_team_agent_list",
      "agent_team_agent_upsert",
      "agent_team_agent_reset",
      "agent_team_agent_delete",
      "agent_team_agent_preview_prompt",
      "agent_team_worker_spawn",
      "agent_team_worker_history",
      "agent_team_worker_turns",
      "agent_team_worker_steer",
      "agent_team_worker_followup",
      "agent_team_worker_cancel",
      "agent_team_worker_retry",
      "agent_team_worker_handoff",
      "agent_team_worktree_merge",
      "agent_team_worktree_discard",
      "agent_team_policy_update",
      "agent_team_playbook_list",
      "agent_team_playbook_run_list",
      "agent_team_playbook_run_start",
      "agent_team_playbook_run_advance",
      "agent_team_playbook_run_cancel",
      "thread_artifact_list",
      "thread_artifact_upsert",
      "thread_artifact_set_pinned",
      "thread_artifact_delete",
      "thread_promote_to_orchestrator",
      "thread_promote_to_orchestrator",
      "thread_set_team_mode",
      "agent_team_worker_reply_decision",
      "agent_team_worker_reply_decision",
      "agent_team_worker_list_events",
    ]);
    expect(frames[0]?.params).toEqual({});
    expect(frames[1]?.params).toEqual({ input: { agent_id: "custom" } });
    expect(frames[2]?.params).toEqual({ agent_id: null });
    expect(frames[3]?.params).toEqual({ agent_id: "custom" });
    expect(frames[4]?.params).toEqual({
      agent_id: "scout",
      system_prompt_override: "Custom prompt",
      permission_policy_override: null,
    });
    expect(frames[5]?.params.trigger_source).toBe("user_mention");
    expect(frames[6]?.params).toEqual({
      thread_id: "t1",
      worker_id: "w1",
      after_sequence: 0,
      limit: null,
    });
    expect(frames[7]?.params).toEqual({
      thread_id: "t1",
      worker_id: "w1",
    });
    expect(frames[11]?.params).toEqual({
      thread_id: "t1",
      worker_id: "w1",
      provider: null,
      model: null,
      reasoning_effort: null,
    });
    expect(frames[15]?.params).toEqual({
      max_concurrency: 2,
      auto_merge_if_clean: null,
      review_rounds_limit: null,
      auto_feedback_to_lead: false,
    });
    expect(frames[16]?.params).toEqual({});
    expect(frames[17]?.params).toEqual({ thread_id: "t1" });
    expect(frames[18]?.params).toEqual({
      thread_id: "t1",
      playbook_id: "feature-flow",
      parent_turn_id: null,
      goal: null,
      permission_mode: null,
    });
    expect(frames[19]?.params).toEqual({
      thread_id: "t1",
      playbook_run_id: "pb-1",
      note: null,
    });
    expect(frames[21]?.params).toEqual({ thread_id: "t1" });
    expect(frames[23]?.params).toEqual({
      thread_id: "t1",
      artifact_id: "a-1",
      pinned: false,
    });
    expect(frames[24]?.params).toEqual({
      thread_id: "t1",
      artifact_id: "a-1",
    });
    expect(frames[25]?.params).toEqual({
      thread_id: "t1",
      provider: "claude",
      model: "claude-sonnet",
      reasoning_effort: "high",
      message: "orchestrate",
      start_workflow: true,
    });
    expect(frames[26]?.params).toEqual({
      thread_id: "t2",
      provider: null,
      model: null,
      reasoning_effort: null,
      message: null,
      start_workflow: null,
    });
    expect(frames[27]?.params).toEqual({
      thread_id: "t1",
      mode: "standard",
    });
    expect(frames[28]?.params).toEqual({
      thread_id: "t1",
      worker_id: "w1",
      decision_id: "d-1",
      text: "use option A",
    });
    expect(frames[29]?.params).toEqual({
      thread_id: "t1",
      worker_id: "w1",
      decision_id: null,
      text: "no decision id",
    });
    expect(frames[30]?.params).toEqual({
      thread_id: "t1",
      worker_id: null,
      after_created_at: null,
      limit: null,
    });
    expect(client.agentTeamWorkerSpawn.name).toMatch(/^bound /);
    expect(client.threadPromoteToOrchestrator.name).toMatch(/^bound /);
    expect(client.threadSetTeamMode.name).toMatch(/^bound /);
    expect(client.agentTeamWorkerReplyDecision.name).toMatch(/^bound /);
    expect(client.agentTeamWorkerListEvents.name).toMatch(/^bound /);
    expect("agentTeamRoleList" in client).toBe(false);
    expect("agentTeamRunSpawn" in client).toBe(false);
  });
});
