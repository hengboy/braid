import type {
  AgentTeamPolicy,
  AgentTeamRoleProfile,
  AgentTeamRunItem,
  AgentTeamRunSummary,
  EventEnvelope,
  HostDescriptor,
  Thread,
  ThreadSubscribeResult,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { HttpClient } from "../src/http-client";
import { agentTeamKeys } from "../src/queries";
import { RpcClient, type RpcSocket } from "../src/rpc-client";
import { createBraidStore } from "../src/store";

function thread(threadId: string): Thread {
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
  };
}

function run(
  runId: string,
  overrides: Partial<AgentTeamRunSummary> = {},
): AgentTeamRunSummary {
  return {
    run_id: runId,
    parent_thread_id: "t1",
    parent_turn_id: null,
    trigger_source: "user_mention",
    role_id: "scout",
    title: `Run ${runId}`,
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
    },
    status: "running",
    verdict: null,
    result_summary: null,
    error_code: null,
    error_message: null,
    usage: null,
    changed_files: [],
    review_round: 0,
    summarized_to_lead: false,
    item_count: 0,
    last_sequence: 0,
    created_at: 100,
    started_at: 100,
    finished_at: null,
    ...overrides,
  };
}

function item(
  sequence: number,
  overrides: Partial<AgentTeamRunItem> = {},
): AgentTeamRunItem {
  return {
    run_id: "run-1",
    sequence,
    kind: "assistant_text",
    text: `item ${sequence}`,
    tool_name: null,
    created_at: 100 + sequence,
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
  agentTeamRuns: AgentTeamRunSummary[],
  agentTeamPolicy: AgentTeamPolicy | null = policy,
  threadId = "t1",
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
    agent_team_runs: agentTeamRuns,
    agent_team_policy: agentTeamPolicy,
  };
}

function event(seq: number, payload: EventEnvelope["event"]): EventEnvelope {
  return { seq, stream_id: "thread:t1", event: payload };
}

describe("agent-team client-runtime store", () => {
  it("merges snapshot Agent Team runs and policy into the host slice", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-2", { created_at: 200 })]),
    );
    store.applySnapshot(
      "h",
      "t1",
      snapshot(
        [
          run("run-1", { created_at: 100 }),
          run("run-2", { created_at: 200, status: "completed" }),
        ],
        { ...policy, max_concurrency: 6 },
      ),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamRunsByThread.t1?.map((entry) => entry.run_id)).toEqual(
      ["run-1", "run-2"],
    );
    expect(host.agentTeamRunsByThread.t1?.[1]?.status).toBe("completed");
    expect(host.agentTeamPolicyByThread.t1?.max_concurrency).toBe(6);
  });

  it("replaces snapshot runs authoritatively and drops stale runs and traces", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-1"), run("run-2", { created_at: 200 })]),
    );
    store.applyAgentTeamHistory("h", {
      run_id: "run-1",
      items: [item(1)],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyAgentTeamHistory("h", {
      run_id: "run-2",
      items: [item(1, { run_id: "run-2" })],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-2", { created_at: 200, status: "completed" })]),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamRunsByThread.t1?.map((entry) => entry.run_id)).toEqual(
      ["run-2"],
    );
    expect(host.agentTeamItemsByRun["run-1"]).toBeUndefined();
    expect(host.agentTeamItemsByRun["run-2"]).toHaveLength(1);
  });

  it("folds run, item, guardrail and policy events without duplicating guardrail items", () => {
    const store = createBraidStore();
    store.applySnapshot("h", "t1", snapshot([]));
    store.applyEvent(
      "h",
      event(1, { type: "agent_team_run_updated", run: run("run-1") }),
    );
    store.applyEvent(
      "h",
      event(2, {
        type: "agent_team_run_item_appended",
        item: item(2, { text: "second" }),
      }),
    );
    store.applyEvent(
      "h",
      event(3, {
        type: "agent_team_run_item_appended",
        item: item(1, { text: "first" }),
      }),
    );
    // A replayed item sequence stays a single row.
    store.applyEvent(
      "h",
      event(4, {
        type: "agent_team_run_item_appended",
        item: item(1, { text: "duplicate" }),
      }),
    );
    store.applyEvent(
      "h",
      event(5, {
        type: "agent_team_run_item_appended",
        item: item(3, {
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
        run_id: "run-1",
        reason: "read_only_guardrail",
        detail: "write outside scope",
      }),
    );
    store.applyEvent(
      "h",
      event(7, {
        type: "agent_team_run_updated",
        run: run("run-1", { status: "completed", result_summary: "done" }),
      }),
    );
    store.applyEvent(
      "h",
      event(8, {
        type: "agent_team_policy_updated",
        policy: { ...policy, max_concurrency: 5 },
      }),
    );
    const host = store.getState().hosts.h;
    expect(host.agentTeamRunsByThread.t1?.[0]?.status).toBe("completed");
    expect(host.agentTeamRunsByThread.t1?.[0]?.result_summary).toBe("done");
    const items = host.agentTeamItemsByRun["run-1"] ?? [];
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

  it("cleans agent_team slices on thread deletion and LRU eviction", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-1", { parent_thread_id: "t1" })]),
    );
    store.applyAgentTeamHistory("h", {
      run_id: "run-1",
      items: [item(1)],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyEvent(
      "h",
      event(2, { type: "thread_deleted", thread_id: "t1" }),
    );
    let host = store.getState().hosts.h;
    expect(host.agentTeamRunsByThread.t1).toBeUndefined();
    expect(host.agentTeamItemsByRun["run-1"]).toBeUndefined();
    expect(host.agentTeamPolicyByThread.t1).toBeUndefined();

    const ids = Array.from({ length: 14 }, (_, index) => `t${index + 1}`);
    for (const id of ids) {
      store.applySnapshot(
        "h",
        id,
        snapshot([run(`run-${id}`, { parent_thread_id: id })], policy, id),
      );
      store.applyAgentTeamHistory("h", {
        run_id: `run-${id}`,
        items: [item(1, { run_id: `run-${id}` })],
        has_more: false,
        next_after_sequence: 1,
      });
      store.touchThread("h", id);
    }
    host = store.getState().hosts.h;
    expect(host.agentTeamRunsByThread.t1).toBeUndefined();
    expect(host.agentTeamItemsByRun["run-t1"]).toBeUndefined();
    expect(host.agentTeamPolicyByThread.t1).toBeUndefined();
    expect(host.agentTeamRunsByThread.t2).toBeUndefined();
    expect(host.agentTeamRunsByThread.t3).toHaveLength(1);
    expect(host.agentTeamItemsByRun["run-t3"]).toHaveLength(1);
    expect(host.agentTeamPolicyByThread.t3).toEqual(policy);
  });

  it("merges paginated history items into the run slice", () => {
    const store = createBraidStore();
    store.applyAgentTeamHistory("h", {
      run_id: "run-1",
      items: [item(2), item(1)],
      has_more: false,
      next_after_sequence: 2,
    });
    store.applyAgentTeamHistory("h", {
      run_id: "run-1",
      items: [item(2, { text: "updated?" }), item(3)],
      has_more: false,
      next_after_sequence: 3,
    });
    const items = store.getState().hosts.h.agentTeamItemsByRun["run-1"] ?? [];
    expect(items.map((entry) => entry.sequence)).toEqual([1, 2, 3]);
    expect(items[1]?.text).toBe("item 2");
  });

  it("exposes agent_team query keys and HTTP reads", async () => {
    const calls: string[] = [];
    const http = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async (url: string) => {
        calls.push(url);
        if (url.includes("/api/agent_team/roles")) {
          return new Response(
            JSON.stringify({
              roles: [
                {
                  role_id: "scout",
                  display_name: "Scout",
                } as AgentTeamRoleProfile,
              ],
            }),
            { status: 200 },
          );
        }
        return new Response(
          JSON.stringify({ files: [], patches: [], has_more: false }),
          { status: 200 },
        );
      }) as typeof fetch,
    });
    // Detached methods keep their client binding.
    const listRoles = http.listAgentTeamRoles;
    const roles = await listRoles();
    expect(roles).toHaveLength(1);
    expect(calls[0]).toBe("https://host.example/api/agent_team/roles");
    const diff = await http.getAgentTeamRunDiff("t1", "run-1");
    expect(diff.has_more).toBe(false);
    expect(calls[1]).toBe(
      "https://host.example/api/threads/t1/agent-team-runs/run-1/diff",
    );
    expect(agentTeamKeys.roles("h").queryKey).toEqual([
      "h",
      "agent_team",
      "roles",
    ]);
    expect(agentTeamKeys.runDiff("h", "t1", "run-1").queryKey).toEqual([
      "h",
      "agent_team",
      "run-diff",
      "t1",
      "run-1",
    ]);
  });

  it("sends every agent_team RPC method with its wire name", async () => {
    const frames: Array<{ method: string; params: Record<string, unknown> }> =
      [];
    const descriptor: HostDescriptor = {
      host_id: "hostA",
      display_name: "Host A",
      kind: "local_embedded",
      os: "macos",
      arch: "aarch64",
      server_version: "1",
      protocol_version: 4,
      min_compatible_protocol: 4,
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
    await client.agentTeamRoleList();
    await client.agentTeamRoleUpsert({
      input: { role_id: "custom" },
    });
    await client.agentTeamRoleReset({});
    await client.agentTeamRoleDelete({
      role_id: "custom",
    });
    await client.agentTeamRolePreviewPrompt({
      role_id: "scout",
      system_prompt_override: "Custom prompt",
    });
    await client.agentTeamRunSpawn({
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
          },
        },
      ],
    });
    await client.agentTeamRunHistory({
      thread_id: "t1",
      run_id: "r1",
      after_sequence: 0,
    });
    await client.agentTeamRunSteer({
      thread_id: "t1",
      run_id: "r1",
      text: "steer",
    });
    await client.agentTeamRunFollowup({
      thread_id: "t1",
      run_id: "r1",
      text: "follow",
    });
    await client.agentTeamRunCancel({ thread_id: "t1", run_id: "r1" });
    await client.agentTeamRunRetry({ thread_id: "t1", run_id: "r1" });
    await client.agentTeamRunHandoff({ thread_id: "t1", run_id: "r1" });
    await client.agentTeamWorktreeMerge({ thread_id: "t1", run_id: "r1" });
    await client.agentTeamWorktreeDiscard({ thread_id: "t1", run_id: "r1" });
    await client.agentTeamPolicyUpdate({
      max_concurrency: 2,
      auto_feedback_to_lead: false,
    });
    expect(frames.map((frame) => frame.method)).toEqual([
      "agent_team_role_list",
      "agent_team_role_upsert",
      "agent_team_role_reset",
      "agent_team_role_delete",
      "agent_team_role_preview_prompt",
      "agent_team_run_spawn",
      "agent_team_run_history",
      "agent_team_run_steer",
      "agent_team_run_followup",
      "agent_team_run_cancel",
      "agent_team_run_retry",
      "agent_team_run_handoff",
      "agent_team_worktree_merge",
      "agent_team_worktree_discard",
      "agent_team_policy_update",
    ]);
    expect(frames[0]?.params).toEqual({});
    expect(frames[1]?.params).toEqual({ input: { role_id: "custom" } });
    expect(frames[2]?.params).toEqual({ role_id: null });
    expect(frames[3]?.params).toEqual({ role_id: "custom" });
    expect(frames[4]?.params).toEqual({
      role_id: "scout",
      system_prompt_override: "Custom prompt",
      permission_policy_override: null,
    });
    expect(frames[5]?.params.trigger_source).toBe("user_mention");
    expect(frames[14]?.params).toEqual({
      max_concurrency: 2,
      auto_merge_if_clean: null,
      review_rounds_limit: null,
      auto_feedback_to_lead: false,
    });
    expect(client.agentTeamRunSpawn.name).toMatch(/^bound /);
  });
});
