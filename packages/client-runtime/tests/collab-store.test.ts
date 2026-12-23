import type {
  CollabPolicy,
  CollabRoleProfile,
  CollabRunItem,
  CollabRunSummary,
  EventEnvelope,
  HostDescriptor,
  Thread,
  ThreadSubscribeResult,
} from "@braid/protocol-ts";
import { describe, expect, it } from "vitest";
import { HttpClient } from "../src/http-client";
import { collabKeys } from "../src/queries";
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
  overrides: Partial<CollabRunSummary> = {},
): CollabRunSummary {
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
  overrides: Partial<CollabRunItem> = {},
): CollabRunItem {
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

const policy: CollabPolicy = {
  max_concurrency: 4,
  auto_merge_if_clean: false,
  review_rounds_used: 0,
  review_rounds_limit: 2,
};

function snapshot(
  collabRuns: CollabRunSummary[],
  collabPolicy: CollabPolicy | null = policy,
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
    collab_runs: collabRuns,
    collab_policy: collabPolicy,
  };
}

function event(seq: number, payload: EventEnvelope["event"]): EventEnvelope {
  return { seq, stream_id: "thread:t1", event: payload };
}

describe("collaborative client-runtime store", () => {
  it("merges snapshot collaborative runs and policy into the host slice", () => {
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
    expect(host.collabRunsByThread.t1?.map((entry) => entry.run_id)).toEqual([
      "run-1",
      "run-2",
    ]);
    expect(host.collabRunsByThread.t1?.[1]?.status).toBe("completed");
    expect(host.collabPolicyByThread.t1?.max_concurrency).toBe(6);
  });

  it("replaces snapshot runs authoritatively and drops stale runs and traces", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-1"), run("run-2", { created_at: 200 })]),
    );
    store.applyCollabHistory("h", {
      run_id: "run-1",
      items: [item(1)],
      has_more: false,
      next_after_sequence: 1,
    });
    store.applyCollabHistory("h", {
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
    expect(host.collabRunsByThread.t1?.map((entry) => entry.run_id)).toEqual([
      "run-2",
    ]);
    expect(host.collabItemsByRun["run-1"]).toBeUndefined();
    expect(host.collabItemsByRun["run-2"]).toHaveLength(1);
  });

  it("folds run, item, guardrail and policy events without duplicating guardrail items", () => {
    const store = createBraidStore();
    store.applySnapshot("h", "t1", snapshot([]));
    store.applyEvent(
      "h",
      event(1, { type: "collab_run_updated", run: run("run-1") }),
    );
    store.applyEvent(
      "h",
      event(2, {
        type: "collab_run_item_appended",
        item: item(2, { text: "second" }),
      }),
    );
    store.applyEvent(
      "h",
      event(3, {
        type: "collab_run_item_appended",
        item: item(1, { text: "first" }),
      }),
    );
    // A replayed item sequence stays a single row.
    store.applyEvent(
      "h",
      event(4, {
        type: "collab_run_item_appended",
        item: item(1, { text: "duplicate" }),
      }),
    );
    store.applyEvent(
      "h",
      event(5, {
        type: "collab_run_item_appended",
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
        type: "collab_guardrail_blocked",
        run_id: "run-1",
        reason: "read_only_guardrail",
        detail: "write outside scope",
      }),
    );
    store.applyEvent(
      "h",
      event(7, {
        type: "collab_run_updated",
        run: run("run-1", { status: "completed", result_summary: "done" }),
      }),
    );
    store.applyEvent(
      "h",
      event(8, {
        type: "collab_policy_updated",
        thread_id: "t1",
        policy: { ...policy, review_rounds_used: 1 },
      }),
    );
    const host = store.getState().hosts.h;
    expect(host.collabRunsByThread.t1?.[0]?.status).toBe("completed");
    expect(host.collabRunsByThread.t1?.[0]?.result_summary).toBe("done");
    const items = host.collabItemsByRun["run-1"] ?? [];
    expect(items.map((entry) => entry.sequence)).toEqual([1, 2, 3]);
    expect(items[0]?.text).toBe("first");
    expect(items[2]).toMatchObject({
      kind: "guardrail_blocked",
      text: "Blocked by read-only guardrail: write outside scope",
    });
    expect(
      items.filter((entry) => entry.kind === "guardrail_blocked"),
    ).toHaveLength(1);
    expect(host.collabPolicyByThread.t1?.review_rounds_used).toBe(1);
  });

  it("cleans collab slices on thread deletion and LRU eviction", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "h",
      "t1",
      snapshot([run("run-1", { parent_thread_id: "t1" })]),
    );
    store.applyCollabHistory("h", {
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
    expect(host.collabRunsByThread.t1).toBeUndefined();
    expect(host.collabItemsByRun["run-1"]).toBeUndefined();
    expect(host.collabPolicyByThread.t1).toBeUndefined();

    const ids = Array.from({ length: 14 }, (_, index) => `t${index + 1}`);
    for (const id of ids) {
      store.applySnapshot(
        "h",
        id,
        snapshot([run(`run-${id}`, { parent_thread_id: id })], policy, id),
      );
      store.applyCollabHistory("h", {
        run_id: `run-${id}`,
        items: [item(1, { run_id: `run-${id}` })],
        has_more: false,
        next_after_sequence: 1,
      });
      store.touchThread("h", id);
    }
    host = store.getState().hosts.h;
    expect(host.collabRunsByThread.t1).toBeUndefined();
    expect(host.collabItemsByRun["run-t1"]).toBeUndefined();
    expect(host.collabPolicyByThread.t1).toBeUndefined();
    expect(host.collabRunsByThread.t2).toBeUndefined();
    expect(host.collabRunsByThread.t3).toHaveLength(1);
    expect(host.collabItemsByRun["run-t3"]).toHaveLength(1);
    expect(host.collabPolicyByThread.t3).toEqual(policy);
  });

  it("merges paginated history items into the run slice", () => {
    const store = createBraidStore();
    store.applyCollabHistory("h", {
      run_id: "run-1",
      items: [item(2), item(1)],
      has_more: false,
      next_after_sequence: 2,
    });
    store.applyCollabHistory("h", {
      run_id: "run-1",
      items: [item(2, { text: "updated?" }), item(3)],
      has_more: false,
      next_after_sequence: 3,
    });
    const items = store.getState().hosts.h.collabItemsByRun["run-1"] ?? [];
    expect(items.map((entry) => entry.sequence)).toEqual([1, 2, 3]);
    expect(items[1]?.text).toBe("item 2");
  });

  it("exposes collab query keys and HTTP reads", async () => {
    const calls: string[] = [];
    const http = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async (url: string) => {
        calls.push(url);
        if (url.includes("/api/collab/roles")) {
          return new Response(
            JSON.stringify({
              roles: [
                {
                  role_id: "scout",
                  display_name: "Scout",
                } as CollabRoleProfile,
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
    const listRoles = http.listCollabRoles;
    const roles = await listRoles({ thread_id: "t1" });
    expect(roles).toHaveLength(1);
    expect(calls[0]).toBe("https://host.example/api/collab/roles?thread_id=t1");
    const diff = await http.getCollabRunDiff("t1", "run-1");
    expect(diff.has_more).toBe(false);
    expect(calls[1]).toBe(
      "https://host.example/api/threads/t1/collab-runs/run-1/diff",
    );
    expect(collabKeys.roles("h", { thread_id: "t1" }).queryKey).toEqual([
      "h",
      "collab",
      "roles",
      null,
      null,
      "t1",
    ]);
    expect(collabKeys.runDiff("h", "t1", "run-1").queryKey).toEqual([
      "h",
      "collab",
      "run-diff",
      "t1",
      "run-1",
    ]);
  });

  it("sends every collab RPC method with its wire name", async () => {
    const frames: Array<{ method: string; params: Record<string, unknown> }> =
      [];
    const descriptor: HostDescriptor = {
      host_id: "hostA",
      display_name: "Host A",
      kind: "local_embedded",
      os: "macos",
      arch: "aarch64",
      server_version: "1",
      protocol_version: 3,
      min_compatible_protocol: 3,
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
    await client.collabRoleList({ project_id: "p1" });
    await client.collabRoleUpsert({
      input: { scope_kind: "global", role_id: "custom" },
    });
    await client.collabRoleReset({ scope_kind: "global" });
    await client.collabRoleDelete({ scope_kind: "global", role_id: "custom" });
    await client.collabRolePreviewPrompt({ role_id: "scout" });
    await client.collabRunSpawn({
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
    await client.collabRunHistory({
      thread_id: "t1",
      run_id: "r1",
      after_sequence: 0,
    });
    await client.collabRunSteer({
      thread_id: "t1",
      run_id: "r1",
      text: "steer",
    });
    await client.collabRunFollowup({
      thread_id: "t1",
      run_id: "r1",
      text: "follow",
    });
    await client.collabRunCancel({ thread_id: "t1", run_id: "r1" });
    await client.collabRunRetry({ thread_id: "t1", run_id: "r1" });
    await client.collabRunHandoff({ thread_id: "t1", run_id: "r1" });
    await client.collabWorktreeMerge({ thread_id: "t1", run_id: "r1" });
    await client.collabWorktreeDiscard({ thread_id: "t1", run_id: "r1" });
    await client.collabPolicyUpdate({
      thread_id: "t1",
      max_concurrency: 2,
    });
    expect(frames.map((frame) => frame.method)).toEqual([
      "collab_role_list",
      "collab_role_upsert",
      "collab_role_reset",
      "collab_role_delete",
      "collab_role_preview_prompt",
      "collab_run_spawn",
      "collab_run_history",
      "collab_run_steer",
      "collab_run_followup",
      "collab_run_cancel",
      "collab_run_retry",
      "collab_run_handoff",
      "collab_worktree_merge",
      "collab_worktree_discard",
      "collab_policy_update",
    ]);
    expect(frames[5]?.params.trigger_source).toBe("user_mention");
    expect(frames[14]?.params).toMatchObject({
      thread_id: "t1",
      max_concurrency: 2,
    });
    expect(client.collabRunSpawn.name).toMatch(/^bound /);
  });
});
