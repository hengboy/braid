/** @vitest-environment jsdom */

import type {
  Activity,
  Approval,
  BackgroundTaskSummary,
  BrowserAction,
  BrowserApproval,
  BrowserDownload,
  BrowserHostFacts,
  BrowserPagePrompt,
  BrowserSession,
  BrowserSubagentRun,
  BrowserSubagentStep,
  ControlLease,
  EventEnvelope,
  FileSearchResponse,
  HostDescriptor,
  InitProjectRequest,
  Project,
  ProjectDefaultsResponse,
  ProjectIssues,
  ProjectPullRequests,
  ProviderQuotasResponse,
  ProviderSummary,
  ServerEvent,
  SubagentCapabilities,
  SubagentHistoryResult,
  SubagentItem,
  SubagentRun,
  SubagentSummary,
  Thread,
  ThreadSearchResponse,
  ThreadStatus,
  ThreadSubscribeResult,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  TurnStatus,
  UsageSummary,
} from "@braid/protocol-ts";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { type DiffQueryParams, HttpClient } from "../src/http-client";
import { PtyClient } from "../src/pty-client";
import { diffKeys, projectKeys, threadKeys, turnKeys } from "../src/queries";
import {
  DEFAULT_THREAD_SUBSCRIBE_LIMIT,
  RpcClient,
  type RpcClientOptions,
  type RpcSocket,
} from "../src/rpc-client";
import { parseShortcut, serializeShortcut } from "../src/shortcuts";
import {
  type AttentionEvent,
  type BraidStoreApi,
  createBraidStore,
  MAX_ATTENTION_EVENTS,
  MAX_ATTENTION_KEYS,
  MAX_LIVE_CREATED_THREADS,
  MAX_SUBAGENT_ITEMS_PER_RUN,
  OLDER_TURNS_PAGE_SIZE,
  RECENT_THREAD_CACHE_LIMIT,
} from "../src/store";

// --- minimal protocol-shaped fixtures -------------------------------------

function project(projectId: string): Project {
  return {
    project_id: projectId,
    name: projectId,
    root_path: `/repo/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(threadId: string, projectId = "p1"): Thread {
  return {
    thread_id: threadId,
    project_id: projectId,
    workspace_id: `ws-${threadId}`,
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

function turn(
  turnId: string,
  threadId: string,
  ordinal = 1,
  status: TurnStatus = "completed",
): Turn {
  return {
    turn_id: turnId,
    thread_id: threadId,
    ordinal,
    status,
    queue_position: null,
    steer_when_ready_turn_id: null,
    provider: "codex",
    model: "gpt-5",
    reasoning_effort: null,
    user_message: { text: `message ${turnId}`, attachments: [] },
    usage: null,
    error_code: null,
    created_at: 1,
    started_at: null,
    finished_at: null,
    tool_calls: [],
  };
}

function approval(
  approvalId: string,
  threadId: string,
  turnId: string,
): Approval {
  return {
    approval_id: approvalId,
    thread_id: threadId,
    turn_id: turnId,
    kind: "tool_approval",
    status: "pending",
    request: { tool_name: "bash", command: "ls", payload: null },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
}

function providerSummary(providerId: string): ProviderSummary {
  return {
    provider_id: providerId,
    display_name: providerId,
    version: null,
    health: { status: "ready", detail: null },
    capabilities: {
      supports_active_steering: true,
      supports_queued_messages: true,
      supports_interrupt_restart: true,
      supports_active_approval: true,
      supports_reasoning_effort: true,
      supports_plan_mode: true,
      supports_session_resume: true,
      supports_agent_extensions: false,
      supports_subagent_events: false,
      supports_subagent_steer: false,
      supports_subagent_cancel: false,
      supports_child_approval: false,
      supports_session_fork: false,
      permission_modes: ["supervised", "full_access"],
    },
    models: [
      {
        model_id: `${providerId}-model`,
        display_name: `${providerId} model`,
        reasoning_efforts: [],
        default_reasoning_effort: null,
      },
    ],
    catalog_is_authoritative: true,
  };
}

function hostDescriptor(hostId: string, minCompatible = 5): HostDescriptor {
  return {
    host_id: hostId,
    display_name: hostId,
    kind: "remote_headless",
    os: "linux",
    arch: "x86_64",
    server_version: "0.1.0",
    protocol_version: 5,
    min_compatible_protocol: minCompatible,
    available_providers: [],
    capabilities: {
      supports_pty: false,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: false,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_issue_sync: false,
      supports_handoff: false,
      supports_workspace_reopen: false,
      supports_background_tasks: true,
    },
  };
}

function hotSnapshot(
  turnId: string,
  deltaSeq: number,
  text: string,
): TurnHotSnapshot {
  return {
    turn_id: turnId,
    delta_seq: deltaSeq,
    base_seq: 0,
    text,
    reasoning: "",
    active_tools: [],
    approx_bytes: text.length,
    overflow_blob_sha256: null,
    overflow_truncated: false,
  };
}

function envelope(
  seq: number,
  streamId: string,
  event: ServerEvent,
  hookEventId?: string | null,
): EventEnvelope {
  return hookEventId === undefined
    ? { seq, stream_id: streamId, event }
    : { seq, stream_id: streamId, event, hook_event_id: hookEventId };
}

type Behavior = "steer" | "queue";

function readBehavior(store: { getState(): unknown }): Behavior | undefined {
  const state = store.getState() as {
    followUpBehavior?: Behavior;
    hosts?: Record<string, { followUpBehavior?: Behavior }>;
  };
  if (
    state.followUpBehavior === "steer" ||
    state.followUpBehavior === "queue"
  ) {
    return state.followUpBehavior;
  }
  for (const host of Object.values(state.hosts ?? {})) {
    if (
      host.followUpBehavior === "steer" ||
      host.followUpBehavior === "queue"
    ) {
      return host.followUpBehavior;
    }
  }
  return undefined;
}

type SentFrame = {
  jsonrpc: string;
  id: number | string;
  method: string;
  params?: Record<string, unknown> & { command_id?: string };
  command_id?: string;
};

type SocketCapture = {
  protocols?: string[];
  frames: SentFrame[];
  socket?: RpcSocket;
};

function helloFactory(
  helloResult: unknown,
  capture: SocketCapture,
): (url: string, protocols: string[]) => RpcSocket {
  return (_url, protocols) => {
    capture.protocols = protocols;
    const socket: RpcSocket = {
      readyState: 1,
      send(data: string) {
        const frame = JSON.parse(data) as SentFrame;
        capture.frames.push(frame);
        if (frame.method === "session.hello") {
          queueMicrotask(() =>
            socket.onmessage?.(
              JSON.stringify({
                jsonrpc: "2.0",
                id: frame.id,
                result: helloResult,
              }),
            ),
          );
        }
      },
      close() {
        socket.readyState = 3;
      },
    };
    capture.socket = socket;
    queueMicrotask(() => socket.onopen?.());
    return socket;
  };
}

/** Native-WebSocket-shaped fake; `deliver` can emit a raw frame or MessageEvent. */
class FakeWebSocket implements RpcSocket {
  readonly sent: SentFrame[] = [];
  readyState = 1;
  onopen?: () => void;
  onmessage?: (data: string) => void;
  onclose?: () => void;
  onerror?: () => void;
  reply?: (frame: SentFrame) => void;

  constructor(
    readonly url: string,
    readonly protocols: string[],
  ) {}

  send(data: string): void {
    const frame = JSON.parse(data) as SentFrame;
    this.sent.push(frame);
    if (frame.method === "session.hello") {
      queueMicrotask(() => this.reply?.(frame));
    }
  }

  close(): void {
    this.readyState = 3;
  }

  open(): void {
    this.onopen?.();
  }

  deliver(frame: unknown, asMessageEvent = false): void {
    const data = JSON.stringify(frame);
    const payload = (asMessageEvent ? { data } : data) as unknown as string;
    this.onmessage?.(payload);
  }
}

function replyHello(
  socket: FakeWebSocket,
  result: unknown,
  asMessageEvent = false,
): void {
  const hello = socket.sent.find((frame) => frame.method === "session.hello");
  if (!hello) {
    throw new Error("session.hello was not sent");
  }
  socket.deliver({ jsonrpc: "2.0", id: hello.id, result }, asMessageEvent);
}

type StoreWithThreads = BraidStoreApi & {
  setThreads?: (hostId: string, projectId: string, threads: Thread[]) => void;
};

function setThreads(
  store: BraidStoreApi,
  hostId: string,
  projectId: string,
  threads: Thread[],
): void {
  const extended = store as StoreWithThreads;
  if (typeof extended.setThreads !== "function") {
    throw new Error("store.setThreads is not implemented");
  }
  extended.setThreads(hostId, projectId, threads);
}

function hostState(store: BraidStoreApi, hostId = "hostA") {
  return store.getState().hosts[hostId];
}

function headerValue(
  init: Record<string, unknown> | undefined,
  name: string,
): string | undefined {
  const headers = init?.headers as
    | { get?(key: string): string | null }
    | Record<string, string>
    | undefined;
  if (!headers) return undefined;
  if (typeof headers.get === "function") return headers.get(name) ?? undefined;
  const key = Object.keys(headers).find(
    (k) => k.toLowerCase() === name.toLowerCase(),
  );
  return key ? String((headers as Record<string, string>)[key]) : undefined;
}

function jsonResponse(status: number, body: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: {
      get: (name: string) =>
        name.toLowerCase() === "content-type" ? "application/json" : null,
    },
    json: async () => body,
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  window.localStorage.clear();
});

describe("client runtime", () => {
  it("store_isolates_state_by_host_id", () => {
    const store = createBraidStore();
    store.setHostDescriptor("hostA", hostDescriptor("hostA"));
    store.setProjects("hostA", [project("pA")]);
    store.setProjects("hostB", [project("pB")]);
    store.applyEvent(
      "hostA",
      envelope(1, "tA", { type: "thread_created", thread: thread("tA", "pA") }),
    );
    store.applyEvent(
      "hostB",
      envelope(1, "tB", { type: "thread_created", thread: thread("tB", "pB") }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "tA", {
        type: "turn_queued",
        turn: turn("turnA", "tA", 1, "queued"),
      }),
    );

    const hosts = store.getState().hosts;
    expect(hosts.hostA?.descriptor?.host_id).toBe("hostA");
    expect(hosts.hostB?.descriptor).toBeUndefined();
    expect(hosts.hostA?.projects.map((p) => p.project_id)).toEqual(["pA"]);
    expect(hosts.hostB?.projects.map((p) => p.project_id)).toEqual(["pB"]);
    expect(hosts.hostA?.threads.map((t) => t.thread_id)).toEqual(["tA"]);
    expect(hosts.hostB?.threads.map((t) => t.thread_id)).toEqual(["tB"]);
    expect(hosts.hostA?.queuedTurns.tA?.map((t) => t.turn_id) ?? []).toEqual([
      "turnA",
    ]);
    expect(hosts.hostB?.queuedTurns.tA ?? []).toEqual([]);
    expect(hosts.hostB?.turnsByThread.tA ?? []).toEqual([]);
  });

  it("apply_event_dedupes_committed_sequence", () => {
    const store = createBraidStore();
    const events: EventEnvelope[] = [
      envelope(1, "t1", {
        type: "turn_queued",
        turn: turn("turn-1", "t1", 1, "queued"),
      }),
      envelope(2, "t1", {
        type: "turn_started",
        turn: turn("turn-2", "t1", 2, "running"),
      }),
      envelope(3, "t1", {
        type: "turn_completed",
        turn: turn("turn-3", "t1", 3),
      }),
    ];
    for (const event of events) store.applyEvent("hostA", event);
    for (const event of events) store.applyEvent("hostA", event);

    const host = store.getState().hosts.hostA;
    expect(host?.lastSeqByThread.t1).toBe(3);
    const ids = (host?.turnsByThread.t1 ?? []).map((t) => t.turn_id);
    expect(ids).toEqual(["turn-1", "turn-2", "turn-3"]);
    expect(new Set(ids).size).toBe(ids.length);
  });

  it("apply_snapshot_then_live_deltas_dedupes", () => {
    const store = createBraidStore();
    const snapshot: ThreadSubscribeResult = {
      thread: thread("t1"),
      turns: [turn("turn-1", "t1", 1, "running")],
      queued_turns: [],
      approvals: [approval("a1", "t1", "turn-1")],
      committed_seq: 5,
      hot: hotSnapshot("turn-1", 2, "ab"),
    };
    store.applySnapshot("hostA", "t1", snapshot);

    const host = () => store.getState().hosts.hostA;
    expect(host()?.hotByThread.t1?.text).toBe("ab");
    expect(host()?.lastSeqByThread.t1).toBe(5);

    const delta = (deltaSeq: number, text: string): EventEnvelope =>
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: deltaSeq,
        text,
      });

    store.applyEvent("hostA", delta(1, "z"));
    expect(host()?.hotByThread.t1?.text).toBe("ab");
    store.applyEvent("hostA", delta(2, "z"));
    expect(host()?.hotByThread.t1?.text).toBe("ab");
    store.applyEvent("hostA", delta(3, "c"));
    expect(host()?.hotByThread.t1?.text).toBe("abc");
    expect(host()?.hotByThread.t1?.delta_seq).toBe(3);
    expect(host()?.hotByThread.t1?.first_token_at).toEqual(expect.any(Number));

    store.applyEvent(
      "hostA",
      envelope(5, "t1", {
        type: "turn_updated",
        turn: turn("turn-1", "t1", 1, "running"),
      }),
    );
    expect(host()?.lastSeqByThread.t1).toBe(5);
    store.applyEvent(
      "hostA",
      envelope(6, "t1", {
        type: "turn_completed",
        turn: turn("turn-1", "t1", 1),
      }),
    );
    expect(host()?.lastSeqByThread.t1).toBe(6);
    expect(
      host()?.turnsByThread.t1?.find((t) => t.turn_id === "turn-1")?.status,
    ).toBe("completed");
  });

  it("delegation_record_turn_completion_keeps_thread_status_and_hot_snapshot", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const offAttention = store.onAttention((event) => seen.push(event));
    store.applySnapshot("hostA", "t1", {
      thread: { ...thread("t1"), status: "working" },
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 1,
      hot: hotSnapshot("parent-turn", 1, "streaming"),
    });

    store.applyEvents("hostA", [
      envelope(2, "thread:t1", {
        type: "turn_completed",
        turn: {
          ...turn("delegated-turn", "t1", 2, "completed"),
          origin: "delegation_record",
        },
      }),
    ]);

    const host = hostState(store);
    expect(host?.threads.find((row) => row.thread_id === "t1")?.status).toBe(
      "working",
    );
    expect(host?.hotByThread.t1?.text).toBe("streaming");
    expect(
      host?.turnsByThread.t1?.find((row) => row.turn_id === "delegated-turn")
        ?.status,
    ).toBe("completed");
    expect(seen).toEqual([]);
    expect(store.getState().attention.events).toEqual([]);
    offAttention();
  });

  it("apply_snapshot_merges_persisted_activities_by_id", () => {
    const store = createBraidStore();
    const activity = (activityId: string, createdAt: number): Activity => ({
      activity_id: activityId,
      thread_id: "t1",
      turn_id: null,
      kind: "system",
      summary: activityId,
      payload: null,
      created_at: createdAt,
    });
    // A live frame delivered the newest card before the subscription reopened.
    store.applyEvent(
      "hostA",
      envelope(9, "t1", {
        type: "activity",
        activity: activity("act-new", 20),
      }),
    );

    store.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 11,
      hot: null,
      activities: [
        activity("act-old", 1),
        activity("act-mid", 10),
        activity("act-new", 20),
      ],
      replay_truncated: true,
    });

    expect(
      hostState(store)?.activitiesByThread.t1?.map((item) => item.activity_id),
    ).toEqual(["act-old", "act-mid", "act-new"]);
  });

  it("resync_required_triggers_re_subscription_callback", () => {
    const store = createBraidStore();
    const calls: Array<[string, string]> = [];
    const unsubscribe = store.onResync((hostId, threadId) => {
      calls.push([hostId, threadId]);
    });

    store.applyEvent(
      "hostA",
      envelope(7, "t9", { type: "thread_resync_required", thread_id: "t9" }),
    );
    store.applyEvent(
      "hostB",
      envelope(7, "t9", { type: "thread_resync_required", thread_id: "t9" }),
    );
    expect(calls).toEqual([
      ["hostA", "t9"],
      ["hostB", "t9"],
    ]);

    unsubscribe();
    store.applyEvent(
      "hostA",
      envelope(8, "t9", { type: "thread_resync_required", thread_id: "t9" }),
    );
    expect(calls).toHaveLength(2);
  });

  it("follow_up_behavior_defaults_to_queue_and_toggles", () => {
    const first = createBraidStore();
    first.setHostDescriptor("hostA", hostDescriptor("hostA"));
    expect(readBehavior(first)).toBe("queue");

    first.setFollowUpBehavior("steer");
    expect(readBehavior(first)).toBe("steer");

    const second = createBraidStore();
    second.setHostDescriptor("hostA", hostDescriptor("hostA"));
    expect(readBehavior(second)).toBe("steer");

    for (let i = 0; i < window.localStorage.length; i++) {
      const key = window.localStorage.key(i) ?? "";
      const value = window.localStorage.getItem(key) ?? "";
      expect(key.toLowerCase()).not.toContain("token");
      expect(key.toLowerCase()).not.toContain("auth");
      expect(value.toLowerCase()).not.toContain("token");
      expect(value.toLowerCase()).not.toContain("auth");
      expect(value).not.toMatch(/[0-9a-f]{64}/i);
    }
  });

  it("rpc_client_negotiates_subprotocols_and_hello", async () => {
    const capture: SocketCapture = { frames: [] };
    const makeSocket = helloFactory(
      { host: hostDescriptor("hostA"), session_id: "session-1" },
      capture,
    );
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      token: "secret-token",
      makeSocket,
    });

    const descriptor = await client.connect();
    expect(descriptor.host_id).toBe("hostA");
    expect(capture.protocols).toEqual(["braid.v1", "auth.secret-token"]);
    const hello = capture.frames.find(
      (frame) => frame.method === "session.hello",
    );
    expect(hello?.params).toMatchObject({
      protocol_version: 5,
      min_compatible_protocol: 5,
    });

    // Server events are flat JSON-RPC frames with the envelope at the top level.
    const events: unknown[] = [];
    const resyncs: string[] = [];
    client.onEvent((frame) => events.push(frame));
    client.onResync((threadId) => resyncs.push(threadId));
    const eventFrame = {
      jsonrpc: "2.0",
      method: "braid.event",
      seq: 9,
      stream_id: "t9",
      event: { type: "thread_resync_required", thread_id: "t9" },
    };
    capture.socket?.onmessage?.(JSON.stringify(eventFrame));
    expect(events).toHaveLength(1);
    expect(events[0]).toMatchObject(eventFrame);
    expect(events[0]).not.toHaveProperty("params");
    expect(resyncs).toEqual(["t9"]);

    const badCapture: SocketCapture = { frames: [] };
    const incompatible = new RpcClient({
      hostId: "hostB",
      url: "ws://localhost/ws/rpc",
      makeSocket: helloFactory(
        { host: hostDescriptor("hostB", 6), session_id: "session-2" },
        badCapture,
      ),
    });
    await expect(incompatible.connect()).rejects.toThrow();
  });

  it("rpc_client_correlates_requests_by_id_and_command_id", async () => {
    const capture: SocketCapture = { frames: [] };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket: helloFactory(
        { host: hostDescriptor("hostA"), session_id: "session-1" },
        capture,
      ),
    });
    await client.connect();

    const params = {
      project_id: "p1",
      title: "thread",
      provider: "codex",
      model: "gpt-5",
      reasoning_effort: null,
      permission_mode: "supervised" as const,
      interaction_mode: "normal" as const,
    };
    const first = client.request("thread_create", params, "cmd-1");
    const second = client.request("thread_create", params, "cmd-2");
    await flush();

    const requests = capture.frames.filter(
      (frame) => frame.method === "thread_create",
    );
    expect(requests).toHaveLength(2);
    const commandId = (frame: SentFrame): unknown =>
      frame.params?.command_id ?? frame.command_id;
    expect(commandId(requests[0])).toBe("cmd-1");
    expect(commandId(requests[1])).toBe("cmd-2");
    expect(requests[0].id).not.toBe(requests[1].id);

    capture.socket?.onmessage?.(
      JSON.stringify({
        jsonrpc: "2.0",
        id: requests[1].id,
        result: { thread_id: "second" },
      }),
    );
    capture.socket?.onmessage?.(
      JSON.stringify({
        jsonrpc: "2.0",
        id: requests[0].id,
        result: { thread_id: "first" },
      }),
    );
    await expect(first).resolves.toEqual({ thread_id: "first" });
    await expect(second).resolves.toEqual({ thread_id: "second" });
  });

  it("rpc_client_reconnects_with_exponential_backoff", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
    try {
      const socketTimes: number[] = [];
      const sockets: RpcSocket[] = [];
      const capture: SocketCapture = { frames: [] };
      const makeSocket = (url: string, protocols: string[]): RpcSocket => {
        socketTimes.push(Date.now());
        const socket = helloFactory(
          { host: hostDescriptor("hostA"), session_id: "session-1" },
          capture,
        )(url, protocols);
        sockets.push(socket);
        return socket;
      };
      const client = new RpcClient({
        hostId: "hostA",
        url: "ws://localhost/ws/rpc",
        makeSocket,
      });
      await client.connect();
      expect(socketTimes).toHaveLength(1);

      sockets[0]?.onclose?.();
      await vi.advanceTimersByTimeAsync(10_000);
      expect(socketTimes).toHaveLength(2);

      sockets[1]?.onclose?.();
      await vi.advanceTimersByTimeAsync(20_000);
      expect(socketTimes).toHaveLength(3);

      const firstDelay = socketTimes[1] - socketTimes[0];
      const secondDelay = socketTimes[2] - socketTimes[1];
      expect(firstDelay).toBeGreaterThan(0);
      expect(secondDelay).toBeGreaterThan(firstDelay);
    } finally {
      vi.useRealTimers();
    }
  });

  it("manual connect cancels a pending reconnect", async () => {
    vi.useFakeTimers();
    try {
      const sockets: FakeWebSocket[] = [];
      const makeSocket = (url: string, protocols: string[]): RpcSocket => {
        const socket = new FakeWebSocket(url, protocols);
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      };
      const client = new RpcClient({
        hostId: "hostA",
        url: "ws://localhost/ws/rpc",
        makeSocket,
        baseReconnectDelayMs: 10,
        maxReconnectDelayMs: 10,
      });

      // The first handshake never gets a reply, so closing it schedules a reconnect.
      const failed = client.connect().catch(() => undefined);
      sockets[0]?.onclose?.();
      await flush();
      await expect(failed).resolves.toBeUndefined();
      expect(sockets).toHaveLength(1);

      const events: unknown[] = [];
      client.onEvent((frame) => events.push(frame));
      const reconnected = client.connect();
      await flush();
      replyHello(sockets[1], {
        host: hostDescriptor("hostA"),
        session_id: "surviving",
      });
      await expect(reconnected).resolves.toMatchObject({ host_id: "hostA" });

      // The cancelled timer must not open a third socket.
      await vi.advanceTimersByTimeAsync(100);
      expect(sockets).toHaveLength(2);

      // Frames on the surviving socket still reach listeners.
      sockets[1].deliver({
        jsonrpc: "2.0",
        method: "braid.event",
        seq: 1,
        stream_id: "t1",
        event: { type: "thread_resync_required", thread_id: "t1" },
      });
      expect(events).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("connect reuses an in-flight handshake", async () => {
    const sockets: FakeWebSocket[] = [];
    const makeSocket = (url: string, protocols: string[]): RpcSocket => {
      const socket = new FakeWebSocket(url, protocols);
      sockets.push(socket);
      queueMicrotask(() => socket.open());
      return socket;
    };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });

    const first = client.connect();
    const second = client.connect();
    await flush();
    expect(sockets).toHaveLength(1);

    replyHello(sockets[0], {
      host: hostDescriptor("hostA"),
      session_id: "one-socket",
    });
    const [firstDescriptor, secondDescriptor] = await Promise.all([
      first,
      second,
    ]);
    expect(sockets).toHaveLength(1);
    expect(firstDescriptor.host_id).toBe("hostA");
    expect(secondDescriptor).toEqual(firstDescriptor);
  });

  it("a late reconnect timer does not replace a manually connected socket", async () => {
    vi.useFakeTimers();
    try {
      const sockets: FakeWebSocket[] = [];
      const makeSocket = (url: string, protocols: string[]): RpcSocket => {
        const socket = new FakeWebSocket(url, protocols);
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      };
      const client = new RpcClient({
        hostId: "hostA",
        url: "ws://localhost/ws/rpc",
        makeSocket,
        baseReconnectDelayMs: 10,
        maxReconnectDelayMs: 10,
      });

      // Fail the first handshake so a reconnect timer is armed, then let the
      // timer open the automatic reconnect with its hello still in flight.
      const failed = client.connect().catch(() => undefined);
      sockets[0]?.onclose?.();
      await flush();
      await expect(failed).resolves.toBeUndefined();
      await vi.advanceTimersByTimeAsync(10);
      expect(sockets).toHaveLength(2);

      // A manual connect replaces the in-flight auto socket and completes.
      const manual = client.connect();
      expect(sockets).toHaveLength(3);
      await flush();
      replyHello(sockets[2], {
        host: hostDescriptor("hostA"),
        session_id: "manual",
      });
      await expect(manual).resolves.toMatchObject({ host_id: "hostA" });

      // The replaced auto socket's rejection arms a second timer. It must see the
      // live manual connection and leave it alone when it fires.
      await vi.advanceTimersByTimeAsync(1_000);
      expect(sockets).toHaveLength(3);
      expect(sockets[2].readyState).toBe(1);

      const events: unknown[] = [];
      client.onEvent((frame) => events.push(frame));
      sockets[2].deliver({
        jsonrpc: "2.0",
        method: "braid.event",
        seq: 1,
        stream_id: "t1",
        event: { type: "thread_resync_required", thread_id: "t1" },
      });
      expect(events).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("http_client_uses_cookie_or_bearer_and_parses_errors", async () => {
    const cookieCalls: Array<Record<string, unknown>> = [];
    const cookieClient = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async (url: string, init: Record<string, unknown>) => {
        cookieCalls.push({ url, init });
        return jsonResponse(200, { projects: [project("p1")] });
      }) as typeof fetch,
    });
    await expect(cookieClient.listProjects()).resolves.toEqual([project("p1")]);
    expect(cookieCalls[0]?.init.credentials).toBe("include");
    expect(
      headerValue(
        cookieCalls[0]?.init as Record<string, unknown>,
        "Authorization",
      ),
    ).toBeUndefined();

    const bearerCalls: Array<Record<string, unknown>> = [];
    const bearerClient = new HttpClient({
      baseUrl: "https://host.example",
      token: "secret-token",
      fetchImpl: (async (url: string, init: Record<string, unknown>) => {
        bearerCalls.push({ url, init });
        return jsonResponse(200, { projects: [] });
      }) as typeof fetch,
    });
    await bearerClient.listProjects();
    expect(
      headerValue(
        bearerCalls[0]?.init as Record<string, unknown>,
        "Authorization",
      ),
    ).toBe("Bearer secret-token");

    const errorClient = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async () =>
        jsonResponse(401, {
          code: "unauthenticated",
          message: "sign in",
          detail: null,
        })) as typeof fetch,
    });
    const error = await errorClient
      .listProjects()
      .catch((cause: unknown) => cause);
    expect(error).toBeInstanceOf(Error);
    expect(error).toMatchObject({ code: "unauthenticated" });
  });

  it("client_methods_stay_bound_when_a_caller_detaches_one", async () => {
    const calls: Array<Record<string, unknown>> = [];
    const http = new HttpClient({
      baseUrl: "https://host.example",
      fetchImpl: (async (url: string, init: Record<string, unknown>) => {
        calls.push({ url, init });
        return jsonResponse(200, { projects: [project("p1")] });
      }) as typeof fetch,
    });

    // A component that stores a client method in a local, or hands it to React
    // as a callback, must not lose `this`. Production builds a real HttpClient
    // while the workbench tests use plain `vi.fn` objects, so only the client
    // itself can guard this boundary.
    const detachedListProjects = http.listProjects;
    await expect(detachedListProjects()).resolves.toEqual([project("p1")]);
    expect(calls[0]?.url).toBe("https://host.example/api/projects");

    for (const client of [
      { label: "HttpClient", instance: http },
      {
        label: "RpcClient",
        instance: new RpcClient({
          hostId: "h",
          url: "ws://host.example/ws/rpc",
        }),
      },
      {
        label: "PtyClient",
        instance: new PtyClient({
          baseUrl: "http://host.example",
          sessionId: "session-1",
        }),
      },
    ]) {
      for (const name of Object.getOwnPropertyNames(
        Object.getPrototypeOf(client.instance),
      )) {
        if (name === "constructor") continue;
        const method = (client.instance as Record<string, unknown>)[name];
        if (typeof method !== "function") continue;
        expect(
          method.name,
          `${client.label}.${name} must be bound in the constructor`,
        ).toMatch(/^bound /);
      }
    }
  });

  it("query_keys_always_start_with_host_id", () => {
    const cases: Array<{ host: string; domain: string; value: unknown }> = [
      { host: "hostA", domain: "project", value: projectKeys.list("hostA") },
      {
        host: "hostA",
        domain: "thread",
        value: threadKeys.list("hostA", "p1"),
      },
      { host: "hostA", domain: "turn", value: turnKeys.list("hostA", "t1") },
    ];
    for (const { host, domain, value } of cases) {
      const definition = value as { queryKey?: unknown[]; queryFn?: unknown };
      const key = Array.isArray(value) ? value : definition.queryKey;
      expect(Array.isArray(key)).toBe(true);
      expect(key?.[0]).toBe(host);
      expect(String(key?.[1]).toLowerCase()).toContain(domain);
      if (!Array.isArray(value))
        expect(typeof definition.queryFn).toBe("function");
    }

    const otherHostKey = (projectKeys.list("hostB") as { queryKey: unknown[] })
      .queryKey;
    const firstHostKey = (projectKeys.list("hostA") as { queryKey: unknown[] })
      .queryKey;
    expect(otherHostKey[0]).toBe("hostB");
    expect(firstHostKey[0]).toBe("hostA");
    expect(otherHostKey).not.toEqual(firstHostKey);
  });

  it("rpc_client_parses_native_message_event_frames", async () => {
    const sockets: FakeWebSocket[] = [];
    const makeSocket = (url: string, protocols: string[]): RpcSocket => {
      const socket = new FakeWebSocket(url, protocols);
      sockets.push(socket);
      queueMicrotask(() => socket.open());
      return socket;
    };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
    let resolved: HostDescriptor | undefined;
    let rejected: unknown;
    void client.connect().then(
      (descriptor) => {
        resolved = descriptor;
      },
      (error: unknown) => {
        rejected = error;
      },
    );
    await flush();
    replyHello(
      sockets[0],
      { host: hostDescriptor("hostA"), session_id: "session-1" },
      true,
    );
    await flush();
    expect(rejected).toBeUndefined();
    expect(resolved?.host_id).toBe("hostA");
  });

  it("rpc_client_ignores_malformed_frames_and_keeps_later_replies", async () => {
    const sockets: FakeWebSocket[] = [];
    const makeSocket = (url: string, protocols: string[]): RpcSocket => {
      const socket = new FakeWebSocket(url, protocols);
      sockets.push(socket);
      queueMicrotask(() => socket.open());
      return socket;
    };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
    let resolved: HostDescriptor | undefined;
    let rejected: unknown;
    void client.connect().then(
      (descriptor) => {
        resolved = descriptor;
      },
      (error: unknown) => {
        rejected = error;
      },
    );
    await flush();
    sockets[0].deliver("{not-json");
    replyHello(sockets[0], {
      host: hostDescriptor("hostA"),
      session_id: "after-malformed",
    });
    await flush();
    expect(rejected).toBeUndefined();
    expect(resolved?.host_id).toBe("hostA");
  });

  it("rpc_client_keeps_delivering_after_an_event_listener_throws", async () => {
    const sockets: FakeWebSocket[] = [];
    const makeSocket = (url: string, protocols: string[]): RpcSocket => {
      const socket = new FakeWebSocket(url, protocols);
      sockets.push(socket);
      queueMicrotask(() => socket.open());
      return socket;
    };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
    const connected = client.connect();
    await flush();
    replyHello(sockets[0], {
      host: hostDescriptor("hostA"),
      session_id: "session-1",
    });
    await expect(connected).resolves.toMatchObject({ host_id: "hostA" });

    const seen: number[] = [];
    const resyncs: string[] = [];
    client.onEvent(() => {
      throw new Error("listener boom");
    });
    client.onEvent((frame) => seen.push(frame.seq));
    client.onResync((threadId) => resyncs.push(threadId));

    sockets[0].deliver({
      jsonrpc: "2.0",
      method: "braid.event",
      seq: 1,
      stream_id: "t1",
      event: { type: "thread_resync_required", thread_id: "t1" },
    });
    expect(seen).toEqual([1]);
    expect(resyncs).toEqual(["t1"]);

    // The socket loop keeps reading frames after the throwing listener.
    sockets[0].deliver({
      jsonrpc: "2.0",
      method: "braid.event",
      seq: 2,
      stream_id: "t1",
      event: { type: "turn_completed", turn: turn("turn-1", "t1") },
    });
    expect(seen).toEqual([1, 2]);
  });

  it("rpc_client_offers_only_the_base_subprotocol_without_a_token", async () => {
    const capture: SocketCapture = { frames: [] };
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket: helloFactory(
        { host: hostDescriptor("hostA"), session_id: "session-1" },
        capture,
      ),
    });
    await expect(client.connect()).resolves.toMatchObject({
      host_id: "hostA",
    });
    expect(capture.protocols).toEqual(["braid.v1"]);
  });

  it("rpc_client_rejects_bidirectional_protocol_version_skew", async () => {
    const incompatible: Array<{ label: string; host: HostDescriptor }> = [
      {
        label: "host requires a newer client",
        host: hostDescriptor("host-new", 6),
      },
      {
        label: "host speaks an older protocol",
        host: { ...hostDescriptor("host-old"), protocol_version: 2 },
      },
    ];
    for (const { label, host } of incompatible) {
      const capture: SocketCapture = { frames: [] };
      const client = new RpcClient({
        hostId: host.host_id,
        url: "ws://localhost/ws/rpc",
        makeSocket: helloFactory({ host, session_id: "session-1" }, capture),
      });
      let resolved = false;
      let failure: unknown;
      void client.connect().then(
        () => {
          resolved = true;
        },
        (error: unknown) => {
          failure = error;
        },
      );
      await flush();
      expect(resolved, label).toBe(false);
      expect(String(failure), label).toMatch(/protocol/i);
      expect(client.descriptor, label).toBeUndefined();
    }

    const capture: SocketCapture = { frames: [] };
    const compatible = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket: helloFactory(
        { host: hostDescriptor("hostA"), session_id: "session-1" },
        capture,
      ),
    });
    await expect(compatible.connect()).resolves.toMatchObject({
      host_id: "hostA",
    });
  });

  it("rpc_client_fires_on_reconnect_only_after_reconnect_hello", async () => {
    vi.useFakeTimers();
    try {
      const hook = vi.fn();
      const sockets: FakeWebSocket[] = [];
      const results = [
        { host: hostDescriptor("hostA"), session_id: "initial" },
        { host: hostDescriptor("hostA"), session_id: "reconnected" },
      ];
      const makeSocket = (url: string, protocols: string[]): RpcSocket => {
        const socket = new FakeWebSocket(url, protocols);
        const index = sockets.length;
        socket.reply = (frame) =>
          socket.deliver({
            jsonrpc: "2.0",
            id: frame.id,
            result: results[Math.min(index, results.length - 1)],
          });
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      };
      const options = {
        hostId: "hostA",
        url: "ws://localhost/ws/rpc",
        makeSocket,
        baseReconnectDelayMs: 10,
        maxReconnectDelayMs: 10,
        onReconnect: hook,
      } as RpcClientOptions & { onReconnect?: () => void };
      const client = new RpcClient(options);
      const register = (
        client as RpcClient & { onReconnect?: (listener: () => void) => void }
      ).onReconnect;
      if (typeof register === "function") {
        register.call(client, hook);
      }
      const initial = client.connect();
      await flush();
      await expect(initial).resolves.toMatchObject({ host_id: "hostA" });
      expect(hook).not.toHaveBeenCalled();

      sockets[0].onclose?.();
      await vi.advanceTimersByTimeAsync(100);
      expect(sockets).toHaveLength(2);
      expect(hook).toHaveBeenCalledTimes(1);
      expect(client.sessionId).toBe("reconnected");
    } finally {
      vi.useRealTimers();
    }
  });

  it("store_normalizes_sequence_keys_when_deduping_prefixed_streams", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 5,
      hot: null,
    });
    const host = () => hostState(store);
    expect(host()?.lastSeqByThread.t1).toBe(5);

    store.applyEvent(
      "hostA",
      envelope(5, "thread:t1", {
        type: "turn_updated",
        turn: turn("duplicate", "t1", 1, "running"),
      }),
    );
    expect(host()?.turnsByThread.t1 ?? []).toEqual([]);

    store.applyEvent(
      "hostA",
      envelope(6, "thread:t1", {
        type: "turn_updated",
        turn: turn("fresh", "t1", 2, "running"),
      }),
    );
    expect((host()?.turnsByThread.t1 ?? []).map((t) => t.turn_id)).toEqual([
      "fresh",
    ]);
    expect(host()?.lastSeqByThread.t1).toBe(6);
    expect(host()?.lastSeqByThread["thread:t1"]).toBeUndefined();
  });

  it("store_set_threads_keeps_newer_shared_rows_by_seq_and_updated_at", () => {
    const bySeq = createBraidStore();
    bySeq.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_updated",
        thread: {
          ...thread("t1"),
          last_event_seq: 7,
          updated_at: 4,
          title: "live-newer-seq",
        },
      }),
    );
    setThreads(bySeq, "hostA", "p1", [
      {
        ...thread("t1"),
        last_event_seq: 3,
        updated_at: 99,
        title: "http-stale",
      },
    ]);
    expect(
      hostState(bySeq)?.threads.find((t) => t.thread_id === "t1")?.title,
    ).toBe("live-newer-seq");

    const byTime = createBraidStore();
    byTime.applyEvent(
      "hostA",
      envelope(1, "t2", {
        type: "thread_updated",
        thread: {
          ...thread("t2"),
          last_event_seq: 5,
          updated_at: 8,
          title: "live-newer-time",
        },
      }),
    );
    setThreads(byTime, "hostA", "p1", [
      {
        ...thread("t2"),
        last_event_seq: 5,
        updated_at: 2,
        title: "http-stale",
      },
    ]);
    expect(
      hostState(byTime)?.threads.find((t) => t.thread_id === "t2")?.title,
    ).toBe("live-newer-time");
  });

  it("store_set_threads_preserves_live_created_and_watermarked_rows", () => {
    const live = createBraidStore();
    live.applyEvent(
      "hostA",
      envelope(2, "t-live", {
        type: "thread_created",
        thread: thread("t-live"),
      }),
    );
    setThreads(live, "hostA", "p1", [thread("t-http")]);
    expect(hostState(live)?.threads.map((t) => t.thread_id) ?? []).toContain(
      "t-live",
    );

    const watermark = createBraidStore();
    watermark.applySnapshot("hostA", "t-watermark", {
      thread: thread("t-watermark"),
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 4,
      hot: null,
    });
    setThreads(watermark, "hostA", "p1", [thread("t-http")]);
    expect(hostState(watermark)?.lastSeqByThread["t-watermark"]).toBe(4);
    expect(
      hostState(watermark)?.threads.map((t) => t.thread_id) ?? [],
    ).toContain("t-watermark");
  });

  it("store_set_threads_prunes_unmarked_store_only_rows", () => {
    const store = createBraidStore();
    setThreads(store, "hostA", "p1", [thread("t-stale")]);
    expect(hostState(store)?.threads.map((t) => t.thread_id)).toEqual([
      "t-stale",
    ]);
    setThreads(store, "hostA", "p1", [thread("t-fresh")]);
    expect(hostState(store)?.threads.map((t) => t.thread_id)).toEqual([
      "t-fresh",
    ]);
  });

  it("store_bounds_live_created_thread_markers_to_newest_cap", () => {
    const store = createBraidStore();
    const envelopes: EventEnvelope[] = [];
    for (let index = 1; index <= MAX_LIVE_CREATED_THREADS + 1; index += 1) {
      envelopes.push(
        envelope(0, `t-${index}`, {
          type: "thread_created",
          thread: thread(`t-${index}`),
        }),
      );
    }
    store.applyEvents("hostA", envelopes);
    setThreads(store, "hostA", "p1", [thread("t-http")]);
    const threadIds =
      hostState(store)?.threads.map((item) => item.thread_id) ?? [];
    expect(threadIds).not.toContain("t-1");
    expect(threadIds).toContain("t-2");
    expect(threadIds).toContain(`t-${MAX_LIVE_CREATED_THREADS + 1}`);
    expect(threadIds).toContain("t-http");
  });

  it("store_reduces_tool_progress_activity_and_checkpoint", () => {
    const store = createBraidStore();
    const running: ToolCallProgress = {
      tool_call_id: "call-1",
      name: "bash",
      status: "running",
      output_preview: null,
      blob_sha256: null,
      started_at: 100,
    };
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "tool_progress",
        thread_id: "t1",
        turn_id: "turn-1",
        progress: running,
      }),
    );
    expect(hostState(store)?.hotByThread.t1?.turn_id).toBe("turn-1");
    expect(hostState(store)?.hotByThread.t1?.active_tools).toEqual([running]);
    const runningItems =
      hostState(store)?.hotByThread.t1?.items?.filter(
        (item) => item.kind === "tool_call",
      ) ?? [];
    expect(runningItems).toHaveLength(1);
    expect(runningItems[0]).toMatchObject({
      kind: "tool_call",
      tool_call_id: "call-1",
      created_at: 100,
      finished_at: null,
    });

    const completed: ToolCallProgress = {
      ...running,
      status: "completed",
      finished_at: 250,
    };
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "tool_progress",
        thread_id: "t1",
        turn_id: "turn-1",
        progress: completed,
      }),
    );
    expect(hostState(store)?.hotByThread.t1?.active_tools).toEqual([completed]);
    const completedItems =
      hostState(store)?.hotByThread.t1?.items?.filter(
        (item) => item.kind === "tool_call" && item.tool_call_id === "call-1",
      ) ?? [];
    expect(completedItems).toHaveLength(1);
    expect(completedItems[0]).toMatchObject({
      kind: "tool_call",
      tool_call_id: "call-1",
      created_at: 100,
      finished_at: 250,
    });

    const activity: Activity = {
      activity_id: "act-1",
      thread_id: "t1",
      turn_id: "turn-1",
      kind: "tool_call",
      summary: "ran bash",
      payload: null,
      created_at: 1,
    };
    store.applyEvent(
      "hostA",
      envelope(3, "t1", { type: "activity", activity }),
    );
    store.applyEvent(
      "hostA",
      envelope(4, "t1", {
        type: "checkpoint",
        thread_id: "t1",
        turn_id: "turn-1",
        checkpoint_id: "cp-1",
        progress_summary: "2 deltas",
      }),
    );
    const serialized = JSON.stringify(hostState(store));
    expect(serialized).toContain("ran bash");
    expect(serialized).toContain("cp-1");
    expect(serialized).toContain("2 deltas");
  });

  it("store_terminal_events_clear_hot_state_and_persist_status", () => {
    const cases: Array<{
      label: string;
      event: ServerEvent;
      status: TurnStatus;
    }> = [
      {
        label: "completed",
        event: {
          type: "turn_completed",
          turn: turn("turn-1", "t1", 1, "completed"),
        },
        status: "completed",
      },
      {
        label: "updated",
        event: {
          type: "turn_updated",
          turn: turn("turn-1", "t1", 1, "failed"),
        },
        status: "failed",
      },
      {
        label: "interrupted",
        event: { type: "turn_interrupted", thread_id: "t1", turn_id: "turn-1" },
        status: "interrupted",
      },
    ];
    for (const { label, event, status } of cases) {
      const store = createBraidStore();
      store.applySnapshot("hostA", "t1", {
        thread: thread("t1"),
        turns: [turn("turn-1", "t1", 1, "running")],
        queued_turns: [],
        approvals: [],
        committed_seq: 1,
        hot: hotSnapshot("turn-1", 3, "abc"),
      });
      expect(hostState(store)?.hotByThread.t1, label).toBeDefined();
      store.applyEvent("hostA", envelope(2, "t1", event));
      expect(hostState(store)?.hotByThread.t1, label).toBeUndefined();
      expect(
        hostState(store)?.turnsByThread.t1?.find((t) => t.turn_id === "turn-1")
          ?.status,
        label,
      ).toBe(status);
    }
  });

  it("store_turn_updated_keeps_persisted_assistant_output_and_tools", () => {
    const store = createBraidStore();
    const toolCall: ToolCallProgress = {
      tool_call_id: "call-9",
      name: "read_file",
      status: "completed",
      output_preview: "done",
      blob_sha256: null,
    };
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "turn_updated",
        turn: {
          ...turn("turn-1", "t1", 1, "completed"),
          assistant_message: "final answer",
          reasoning_summary: "considered options",
          tool_calls: [toolCall],
        },
      }),
    );
    const saved = hostState(store)?.turnsByThread.t1?.[0];
    expect(saved?.assistant_message).toBe("final answer");
    expect(saved?.reasoning_summary).toBe("considered options");
    expect(saved?.tool_calls).toEqual([toolCall]);
  });

  it("store_stale_global_summary_thread_updated_cannot_regress_newer_row", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_updated",
        thread: {
          ...thread("t1"),
          status: "running",
          queued_count: 2,
          queue_held: false,
          last_event_seq: 7,
          updated_at: 10,
        },
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "global", {
        type: "thread_updated",
        thread: {
          ...thread("t1"),
          status: "idle",
          queued_count: 0,
          queue_held: true,
          last_event_seq: 3,
          updated_at: 99,
        },
      }),
    );
    const row = hostState(store)?.threads.find((t) => t.thread_id === "t1");
    expect(row?.status).toBe("running");
    expect(row?.queued_count).toBe(2);
    expect(row?.queue_held).toBe(false);
    expect(row?.last_event_seq).toBe(7);
  });

  it("store_snapshot_thread_row_does_not_regress_newer_live_row", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(4, "t1", {
        type: "thread_updated",
        thread: {
          ...thread("t1"),
          status: "running",
          queued_count: 2,
          queue_held: false,
          last_event_seq: 9,
          updated_at: 20,
        },
      }),
    );
    store.applySnapshot("hostA", "t1", {
      thread: {
        ...thread("t1"),
        status: "idle",
        queued_count: 0,
        queue_held: true,
        last_event_seq: 5,
        updated_at: 30,
      },
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 5,
      hot: null,
    });
    const row = hostState(store)?.threads.find((t) => t.thread_id === "t1");
    expect(row?.status).toBe("running");
    expect(row?.queued_count).toBe(2);
    expect(row?.queue_held).toBe(false);
    expect(row?.last_event_seq).toBe(9);
  });

  it("store_thread_updated_archived_at_removes_thread_from_project_list", () => {
    const store = createBraidStore();
    store.setProjects("hostA", [project("p1")]);
    store.applyEvent(
      "hostA",
      envelope(1, "t-active", {
        type: "thread_created",
        thread: thread("t-active", "p1"),
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t-archived", {
        type: "thread_created",
        thread: thread("t-archived", "p1"),
      }),
    );
    const archivedUpdate = {
      type: "thread_updated",
      thread: { ...thread("t-archived", "p1"), archived_at: 1234 },
    } as unknown as ServerEvent;
    store.applyEvent("hostA", envelope(3, "t-archived", archivedUpdate));

    const host = hostState(store);
    expect(host?.threads.map((item) => item.thread_id)).not.toContain(
      "t-archived",
    );
    expect(host?.threads.map((item) => item.thread_id)).toContain("t-active");
    expect(JSON.stringify(host ?? {})).toContain('"archived_at":1234');

    const unarchiveUpdate = {
      type: "thread_updated",
      thread: {
        ...thread("t-archived", "p1"),
        archived_at: null,
        last_event_seq: 4,
        updated_at: 4,
      },
    } as unknown as ServerEvent;
    store.applyEvent("hostA", envelope(4, "t-archived", unarchiveUpdate));
    const restored = hostState(store);
    expect(restored?.threads.map((item) => item.thread_id)).toContain(
      "t-archived",
    );
    expect(restored?.archivedThreads["t-archived"]).toBeUndefined();
  });

  it("store_stale_thread_update_cannot_archive_or_unarchive_newer_row", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_created",
        thread: { ...thread("t1"), last_event_seq: 8, updated_at: 20 },
      }),
    );
    const staleArchive = {
      type: "thread_updated",
      thread: {
        ...thread("t1"),
        archived_at: 1234,
        last_event_seq: 3,
        updated_at: 99,
      },
    } as unknown as ServerEvent;
    store.applyEvent("hostA", envelope(2, "global", staleArchive));
    expect(hostState(store)?.threads.map((t) => t.thread_id)).toContain("t1");
    expect(hostState(store)?.archivedThreads.t1).toBeUndefined();

    const newerArchive = {
      type: "thread_updated",
      thread: {
        ...thread("t1"),
        archived_at: 1234,
        last_event_seq: 9,
        updated_at: 21,
      },
    } as unknown as ServerEvent;
    store.applyEvent("hostA", envelope(10, "t1", newerArchive));
    expect(hostState(store)?.threads.map((t) => t.thread_id)).not.toContain(
      "t1",
    );
    expect(hostState(store)?.archivedThreads.t1?.last_event_seq).toBe(9);

    const staleUnarchive = {
      type: "thread_updated",
      thread: {
        ...thread("t1"),
        archived_at: null,
        last_event_seq: 4,
        updated_at: 99,
      },
    } as unknown as ServerEvent;
    store.applyEvent("hostA", envelope(4, "global", staleUnarchive));
    expect(hostState(store)?.threads.map((t) => t.thread_id)).not.toContain(
      "t1",
    );
    expect(hostState(store)?.archivedThreads.t1?.last_event_seq).toBe(9);
  });

  it("store_thread_deleted_event_clears_thread_and_its_slices", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [turn("turn-done", "t1", 1, "completed")],
      queued_turns: [turn("turn-queued", "t1", 2, "queued")],
      approvals: [approval("appr-1", "t1", "turn-done")],
      committed_seq: 1,
      hot: hotSnapshot("turn-queued", 1, "draft"),
    });
    expect(hostState(store)?.hotByThread.t1).toBeDefined();

    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "thread_deleted",
        thread_id: "t1",
      } as unknown as ServerEvent),
    );

    const host = hostState(store);
    expect(host?.threads.map((item) => item.thread_id)).not.toContain("t1");
    expect(host?.turnsByThread.t1 ?? []).toEqual([]);
    expect(host?.queuedTurns.t1 ?? []).toEqual([]);
    expect(host?.approvalsByThread.t1 ?? []).toEqual([]);
    expect(host?.hotByThread.t1).toBeUndefined();
  });

  it("store_project_deleted_event_removes_project_and_its_threads", () => {
    const store = createBraidStore();
    store.setProjects("hostA", [project("p1"), project("p2")]);
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_created",
        thread: thread("t1", "p1"),
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t2", {
        type: "thread_created",
        thread: thread("t2", "p2"),
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(3, "p1", {
        type: "project_deleted",
        project_id: "p1",
      } as unknown as ServerEvent),
    );

    const host = hostState(store);
    expect(host?.projects.map((item) => item.project_id)).toEqual(["p2"]);
    expect(host?.threads.map((item) => item.thread_id)).toEqual(["t2"]);
  });

  it("store_applies_providers_updated_to_the_host_descriptor", () => {
    const store = createBraidStore();
    const descriptor: HostDescriptor = {
      ...hostDescriptor("hostA"),
      available_providers: [providerSummary("codex")],
    };
    store.setHostDescriptor("hostA", descriptor);
    store.applyEvent(
      "hostA",
      envelope(5, "host:hostA", {
        type: "providers_updated",
        providers: [providerSummary("claude")],
      }),
    );

    const host = hostState(store);
    expect(
      host?.descriptor?.available_providers.map((item) => item.provider_id),
    ).toEqual(["claude"]);
    // Every other descriptor field survives the push.
    expect(host?.descriptor?.host_id).toBe("hostA");
    expect(host?.descriptor?.display_name).toBe(descriptor.display_name);
    expect(host?.descriptor?.capabilities).toEqual(descriptor.capabilities);
    // A host-stream frame never advances a thread watermark.
    expect(host?.lastSeqByThread).toEqual({});
  });

  it("store_replaces_a_placeholder_catalog_with_providers_updated", () => {
    const store = createBraidStore();
    const placeholder = providerSummary("opencode");
    placeholder.catalog_is_authoritative = false;
    placeholder.models = [
      {
        model_id: "opencode/default",
        display_name: "OpenCode default",
        reasoning_efforts: ["low", "medium", "high"],
        default_reasoning_effort: "medium",
      },
    ];
    const descriptor: HostDescriptor = {
      ...hostDescriptor("hostA"),
      available_providers: [placeholder],
    };
    store.setHostDescriptor("hostA", descriptor);
    const repaired = providerSummary("opencode");
    repaired.catalog_is_authoritative = true;
    repaired.models = Array.from({ length: 95 }, (_, index) => ({
      model_id: `opencode-model-${index + 1}`,
      display_name: `OpenCode Model ${index + 1}`,
      reasoning_efforts: [],
      default_reasoning_effort: null,
    }));
    store.applyEvent(
      "hostA",
      envelope(6, "host:hostA", {
        type: "providers_updated",
        providers: [repaired],
      }),
    );

    const host = hostState(store);
    const opencode = host?.descriptor?.available_providers.find(
      (provider) => provider.provider_id === "opencode",
    );
    expect(opencode?.models).toHaveLength(95);
    expect(opencode?.catalog_is_authoritative).toBe(true);
    expect(host?.descriptor?.host_id).toBe("hostA");
    expect(host?.lastSeqByThread).toEqual({});
  });

  it("store_ignores_providers_updated_without_a_descriptor", () => {
    const store = createBraidStore();
    store.setProjects("hostA", [project("p1")]);

    expect(() =>
      store.applyEvent(
        "hostA",
        envelope(0, "host:hostA", {
          type: "providers_updated",
          providers: [providerSummary("codex")],
        }),
      ),
    ).not.toThrow();

    const host = hostState(store);
    expect(host?.descriptor).toBeUndefined();
    expect(host?.projects.map((item) => item.project_id)).toEqual(["p1"]);
    expect(host?.lastSeqByThread).toEqual({});
  });

  it("store_writes_only_preferences_and_no_auth_tokens", async () => {
    const store = createBraidStore();
    expect(readBehavior(store)).toBe("queue");
    const token = "super-secret-device-token-1234567890abcdef";
    const withToken = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      token,
      makeSocket: helloFactory(
        { host: hostDescriptor("hostA"), session_id: "session-token" },
        { frames: [] },
      ),
    });
    await expect(withToken.connect()).resolves.toMatchObject({
      host_id: "hostA",
    });
    const paired = new RpcClient({
      hostId: "hostB",
      url: "ws://localhost/ws/rpc",
      makeSocket: helloFactory(
        { host: hostDescriptor("hostB"), session_id: "session-cookie" },
        { frames: [] },
      ),
    });
    await expect(paired.connect()).resolves.toMatchObject({
      host_id: "hostB",
    });
    store.setFollowUpBehavior("queue");
    expect(readBehavior(store)).toBe("queue");

    const raw = window.localStorage.getItem("braid.preferences");
    expect(raw).not.toBeNull();
    expect(JSON.parse(raw ?? "null")).toEqual({ followUpBehavior: "queue" });
    expect(window.localStorage.length).toBe(1);
    for (let i = 0; i < window.localStorage.length; i++) {
      const key = window.localStorage.key(i) ?? "";
      const value = window.localStorage.getItem(key) ?? "";
      expect(key.toLowerCase()).not.toContain("token");
      expect(key.toLowerCase()).not.toContain("auth");
      expect(value).not.toContain(token);
      expect(value.toLowerCase()).not.toContain("auth");
    }
  });

  it("composer_defaults_round_trip_hydrates_and_null_effort", () => {
    const store = createBraidStore();
    store.setPreferences({
      composerDefaults: {
        providerId: "codex",
        modelId: "gpt-5-codex",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
    });
    const raw = JSON.parse(
      window.localStorage.getItem("braid.preferences") ?? "{}",
    );
    expect(raw.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "gpt-5-codex",
      reasoningEffort: "high",
      permissionMode: "auto_accept_edits",
    });
    const hydrated = createBraidStore();
    expect(hydrated.getState().preferences.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "gpt-5-codex",
      reasoningEffort: "high",
      permissionMode: "auto_accept_edits",
    });
    const s2 = createBraidStore();
    s2.setPreferences({
      composerDefaults: {
        providerId: "codex",
        modelId: "gpt-5-codex",
        reasoningEffort: null,
        permissionMode: "supervised",
      },
    });
    const raw2 = JSON.parse(
      window.localStorage.getItem("braid.preferences") ?? "{}",
    );
    expect(raw2.composerDefaults.reasoningEffort).toBeNull();
    expect(
      createBraidStore().getState().preferences.composerDefaults
        ?.reasoningEffort,
    ).toBeNull();
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({
        composerDefaults: {
          providerId: "codex",
          modelId: "gpt-5-codex",
          reasoningEffort: "",
          permissionMode: "supervised",
        },
      }),
    );
    const s3 = createBraidStore();
    expect(
      s3.getState().preferences.composerDefaults?.reasoningEffort,
    ).toBeUndefined();
    expect(s3.getState().preferences.composerDefaults?.providerId).toBe(
      "codex",
    );
  });

  it("preferences_skip_unchanged_writes_and_notifications", () => {
    const store = createBraidStore();
    const subscriber = vi.fn();
    const unsubscribe = store.subscribe(subscriber);
    const defaults = {
      providerId: "codex",
      modelId: "gpt-5-codex",
      reasoningEffort: "high",
      permissionMode: "supervised" as const,
    };
    store.setPreferences({ composerDefaults: defaults });
    subscriber.mockClear();
    const stored = window.localStorage.getItem("braid.preferences");

    // A submit re-applies the posture it already committed; it must not wake every
    // workbench subscriber or rewrite storage on the keystroke path.
    store.setPreferences({
      composerDefaults: { ...defaults },
    });
    expect(subscriber).not.toHaveBeenCalled();
    expect(window.localStorage.getItem("braid.preferences")).toBe(stored);

    store.setPreferences({
      composerDefaults: { ...defaults, modelId: "gpt-5-codex-mini" },
    });
    expect(subscriber).toHaveBeenCalledTimes(1);
    unsubscribe();
  });

  it("composer_defaults_malformed_rejected_valid_siblings_survive", () => {
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ composerDefaults: "bad" }),
    );
    expect(
      createBraidStore().getState().preferences.composerDefaults,
    ).toBeUndefined();
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({ composerDefaults: ["x"] }),
    );
    expect(
      createBraidStore().getState().preferences.composerDefaults,
    ).toBeUndefined();
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({
        composerDefaults: {
          providerId: "codex",
          modelId: "",
          reasoningEffort: 42,
          permissionMode: "unknown",
        },
      }),
    );
    const mixed = createBraidStore().getState().preferences.composerDefaults;
    expect(mixed?.providerId).toBe("codex");
    expect(mixed?.modelId).toBeUndefined();
    expect(mixed?.reasoningEffort).toBeUndefined();
    expect(mixed?.permissionMode).toBeUndefined();
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({
        composerDefaults: {
          providerId: "codex",
          modelId: "m",
          permissionMode: "yolo",
        },
      }),
    );
    const badMode = createBraidStore().getState().preferences.composerDefaults;
    expect(badMode?.providerId).toBe("codex");
    expect(badMode?.permissionMode).toBeUndefined();
  });

  it("composer_defaults_preserve_siblings_and_are_credential_free", () => {
    window.localStorage.setItem(
      "braid.preferences",
      JSON.stringify({
        layout: {
          sidebarPercent: 20,
          threadPercent: 30,
          sidebarCollapsed: true,
        },
        drawer: { open: true, tab: "diff" },
        diff: { view: "split", wrap: false },
        favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
        followUpBehavior: "queue",
      }),
    );
    const store = createBraidStore();
    store.setPreferences({
      composerDefaults: {
        providerId: "codex",
        modelId: "gpt-5-codex",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
    });
    const raw = window.localStorage.getItem("braid.preferences") ?? "";
    const stored = JSON.parse(raw);
    expect(stored.layout).toEqual({
      sidebarPercent: 20,
      threadPercent: 30,
      sidebarCollapsed: true,
    });
    expect(stored.drawer).toEqual({ open: true, tab: "diff" });
    expect(stored.diff).toEqual({ view: "split", wrap: false });
    expect(stored.favoriteModels).toEqual([
      { providerId: "codex", modelId: "gpt-5" },
    ]);
    expect(stored.followUpBehavior).toBe("queue");
    const lowered = raw.toLowerCase();
    expect(lowered).not.toContain("token");
    expect(lowered).not.toContain("secret");
    expect(lowered).not.toContain("authorization");
  });

  it("composer_defaults_partial_patch_merges_group", () => {
    const store = createBraidStore();
    store.setPreferences({
      composerDefaults: {
        providerId: "codex",
        modelId: "gpt-5-codex",
        reasoningEffort: "high",
        permissionMode: "auto_accept_edits",
      },
    });
    store.setPreferences({
      composerDefaults: { providerId: "claude", modelId: "claude-sonnet-4-5" },
    });
    const cd = store.getState().preferences.composerDefaults;
    expect(cd?.providerId).toBe("claude");
    expect(cd?.modelId).toBe("claude-sonnet-4-5");
    expect(cd?.reasoningEffort).toBe("high");
    expect(cd?.permissionMode).toBe("auto_accept_edits");
  });
});

import type {
  ActionApproval,
  AttachmentInfo,
  CheckpointRecord,
  PaginatedDiffResponse,
  PtySessionInfo,
  QueueReorderResult,
  QuickActionsResponse,
  Workspace,
} from "@braid/protocol-ts";
import { collectAllDiffPages, iterateDiffPages } from "../src/diff-pages";
import * as clientIndex from "../src/index";
import * as clientQueries from "../src/queries";

type FetchCall = { url: string; init: Record<string, unknown> };

function captureHttp(body: unknown): {
  client: HttpClient;
  calls: FetchCall[];
} {
  const calls: FetchCall[] = [];
  const client = new HttpClient({
    baseUrl: "https://host.example",
    token: "device-token",
    fetchImpl: (async (url: string, init?: RequestInit) => {
      calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
      return jsonResponse(200, body);
    }) as typeof fetch,
  });
  return { client, calls };
}

function captureBlob(blob: Blob): { client: HttpClient; calls: FetchCall[] } {
  const calls: FetchCall[] = [];
  const client = new HttpClient({
    baseUrl: "https://host.example",
    token: "device-token",
    fetchImpl: (async (url: string, init?: RequestInit) => {
      calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
      return { ok: true, status: 200, blob: async () => blob } as Response;
    }) as typeof fetch,
  });
  return { client, calls };
}

type HttpClientExtension = {
  updateProject?: (
    projectId: string,
    body: { auto_worktree: boolean },
  ) => Promise<Project>;
  listWorkspaces?: (projectId: string) => Promise<Workspace[]>;
  listCheckpoints?: (threadId: string) => Promise<CheckpointRecord[]>;
  listQuickActions?: (
    projectId: string,
    workspaceId?: string,
  ) => Promise<QuickActionsResponse>;
  listAttachments?: (threadId: string) => Promise<AttachmentInfo[]>;
  listPtySessions?: (workspaceId: string) => Promise<PtySessionInfo[]>;
  createPtySession?: (
    workspaceId: string,
    size: { cols: number; rows: number },
  ) => Promise<PtySessionInfo>;
  closePtySession?: (sessionId: string) => Promise<void>;
  getDiff?: (
    projectId: string,
    params: Record<string, string | number>,
  ) => Promise<PaginatedDiffResponse>;
  uploadAttachment?: (threadId: string, file: File) => Promise<AttachmentInfo>;
  getAttachment?: (attachmentId: string) => Promise<Blob>;
};

function httpExtension(client: HttpClient): HttpClientExtension {
  return client as HttpClientExtension;
}

function workspaceFixture(
  workspaceId: string,
  status: Workspace["status"] = "active",
): Workspace {
  return {
    workspace_id: workspaceId,
    project_id: "p1",
    kind: "worktree",
    status,
    branch_name: `braid/${workspaceId}`,
    worktree_path: `/worktrees/${workspaceId}`,
    created_at: 1,
    updated_at: 1,
  };
}

function checkpointFixture(
  checkpointId: string,
  threadId: string,
): CheckpointRecord {
  return {
    checkpoint_id: checkpointId,
    thread_id: threadId,
    turn_id: "turn-1",
    kind: "turn",
    created_at: 1,
    skipped_files: [],
  };
}

function approvalFixture(
  approvalId: string,
  workspaceId: string,
  status: ActionApproval["status"] = "pending",
): ActionApproval {
  return {
    approval_id: approvalId,
    workspace_id: workspaceId,
    thread_id: "t1",
    action_id: "build",
    command_sha256: "abc123",
    canonical_commands: ["npm test"],
    status,
  };
}

function quickActionsFixture(workspaceId: string): QuickActionsResponse {
  return {
    workspace_id: workspaceId,
    actions: [
      {
        action_id: "build",
        title: "Build",
        description: "run tests",
        commands: [
          {
            action_id: "build",
            command: "npm",
            args: ["test"],
            cwd: ".",
            env: {},
          },
        ],
        trust: "untrusted",
      },
    ],
    warnings: [],
    pending_approvals: [],
  };
}

function attachmentFixture(
  attachmentId: string,
  threadId: string,
): AttachmentInfo {
  return {
    attachment_id: attachmentId,
    thread_id: threadId,
    name: "note.txt",
    mime_type: "text/plain",
    size_bytes: 5,
    sha256: "abc123",
    created_at: 1,
  };
}

function ptySessionFixture(sessionId: string): PtySessionInfo {
  return { session_id: sessionId, status: "running", exit_code: null };
}

function diffPageFixture(): PaginatedDiffResponse {
  return {
    files: [{ path: "src/a.ts", additions: 1, deletions: 0 }],
    patches: [{ path: "src/a.ts", patch: "@@" }],
    next_cursor: null,
    has_more: false,
  };
}

describe("client runtime extension", () => {
  // REQ-001/REQ-010: project settings and workspace listing reach the REST contract.
  it("http_client_patches_project_and_lists_workspaces", async () => {
    const patch = captureHttp({ ...project("p1"), auto_worktree: true });
    const updated = await httpExtension(patch.client).updateProject?.("p1", {
      auto_worktree: true,
    });
    expect(patch.calls[0]?.url).toBe("https://host.example/api/projects/p1");
    expect(patch.calls[0]?.init.method).toBe("PATCH");
    expect(JSON.parse(String(patch.calls[0]?.init.body))).toEqual({
      auto_worktree: true,
    });
    expect(headerValue(patch.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(updated?.auto_worktree).toBe(true);

    const list = captureHttp({ workspaces: [workspaceFixture("ws1")] });
    const workspaces = await httpExtension(list.client).listWorkspaces?.("p1");
    expect(list.calls[0]?.url).toBe(
      "https://host.example/api/projects/p1/workspaces",
    );
    expect(list.calls[0]?.init.method).toBe("GET");
    expect(workspaces).toEqual([workspaceFixture("ws1")]);
  });

  // REQ-003/REQ-005: checkpoint and Quick Action DTOs are parsed from one source.
  it("http_client_lists_checkpoints_and_quick_actions", async () => {
    const checkpointCall = captureHttp({
      checkpoints: [checkpointFixture("cp1", "t1")],
    });
    const checkpoints = await httpExtension(
      checkpointCall.client,
    ).listCheckpoints?.("t1");
    expect(checkpointCall.calls[0]?.url).toBe(
      "https://host.example/api/threads/t1/checkpoints",
    );
    expect(checkpoints).toEqual([checkpointFixture("cp1", "t1")]);

    const plain = captureHttp(quickActionsFixture("main"));
    const actions = await httpExtension(plain.client).listQuickActions?.("p1");
    expect(plain.calls[0]?.url).toBe(
      "https://host.example/api/projects/p1/quick-actions",
    );
    expect(plain.calls[0]?.url).not.toContain("workspace_id");
    expect(actions?.actions[0]?.action_id).toBe("build");

    const scoped = captureHttp(quickActionsFixture("ws1"));
    await httpExtension(scoped.client).listQuickActions?.("p1", "ws1");
    const url = new URL(String(scoped.calls[0]?.url));
    expect(url.pathname).toBe("/api/projects/p1/quick-actions");
    expect(url.searchParams.get("workspace_id")).toBe("ws1");
  });

  // REQ-006/REQ-008: attachment and PTY listings use the exact REST paths.
  it("http_client_lists_attachments_and_pty_sessions", async () => {
    const attachments = captureHttp({
      attachments: [attachmentFixture("att-1", "t1")],
    });
    const listed = await httpExtension(attachments.client).listAttachments?.(
      "t1",
    );
    expect(attachments.calls[0]?.url).toBe(
      "https://host.example/api/threads/t1/attachments",
    );
    expect(listed).toEqual([attachmentFixture("att-1", "t1")]);

    const sessions = captureHttp({ sessions: [ptySessionFixture("s1")] });
    const listedSessions = await httpExtension(
      sessions.client,
    ).listPtySessions?.("ws1");
    expect(sessions.calls[0]?.url).toBe(
      "https://host.example/api/workspaces/ws1/pty",
    );
    expect(listedSessions).toEqual([ptySessionFixture("s1")]);
  });

  it("http_client_reads_thread_artifact_content", async () => {
    const call = captureHttp({
      artifact: {
        artifact_id: "a-plan",
        thread_id: "t1",
        path: "/repo/docs/plan.md",
        title: "plan.md",
        kind: "plan",
        source: "main_session",
        source_worker_id: null,
        pinned: false,
        created_at: 1,
        updated_at: 1,
      },
      content: "# Plan body",
    });
    const content = await call.client.readThreadArtifact("t1", "a-plan");
    expect(call.calls[0]?.url).toBe(
      "https://host.example/api/threads/t1/artifacts/a-plan",
    );
    expect(call.calls[0]?.init.method).toBe("GET");
    expect(content).toBe("# Plan body");
  });

  // REQ-006: PTY creation and close map to the host lifecycle endpoints.
  it("http_client_creates_and_closes_pty_sessions", async () => {
    const create = captureHttp(ptySessionFixture("s1"));
    const created = await httpExtension(create.client).createPtySession?.(
      "ws1",
      { cols: 100, rows: 40 },
    );
    expect(create.calls[0]?.url).toBe(
      "https://host.example/api/workspaces/ws1/pty",
    );
    expect(create.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(create.calls[0]?.init.body))).toMatchObject({
      cols: 100,
      rows: 40,
    });
    expect(created?.session_id).toBe("s1");

    const close = captureHttp(undefined);
    await httpExtension(close.client).closePtySession?.("s1");
    expect(close.calls[0]?.url).toBe("https://host.example/api/pty/s1");
    expect(close.calls[0]?.init.method).toBe("DELETE");
  });

  // REQ-007/AC-019: only caller-supplied diff parameters are serialized.
  it("http_client_sends_only_supplied_diff_params", async () => {
    const page = diffPageFixture();
    const all = captureHttp(page);
    const result = await httpExtension(all.client).getDiff?.("p1", {
      workspace_id: "ws1",
      thread_id: "t1",
      base_ref: "HEAD~1",
      checkpoint_id: "cp1",
      file_path: "src/a.ts",
      limit: 20,
      cursor: "5",
    });
    const url = new URL(String(all.calls[0]?.url));
    expect(url.pathname).toBe("/api/projects/p1/diff");
    expect(Object.fromEntries(url.searchParams.entries())).toEqual({
      workspace_id: "ws1",
      thread_id: "t1",
      base_ref: "HEAD~1",
      checkpoint_id: "cp1",
      file_path: "src/a.ts",
      limit: "20",
      cursor: "5",
    });
    expect(result).toEqual(page);

    const minimal = captureHttp(page);
    await httpExtension(minimal.client).getDiff?.("p1", { limit: 2 });
    const minimalUrl = new URL(String(minimal.calls[0]?.url));
    expect(Array.from(minimalUrl.searchParams.keys())).toEqual(["limit"]);
  });

  // REQ-008/AC-018: uploads use FormData; downloads return an authenticated Blob.
  it("http_client_uploads_form_data_and_downloads_blobs", async () => {
    const file = new File(["hello"], "note.txt", { type: "text/plain" });
    const upload = captureHttp(attachmentFixture("att-1", "t1"));
    const saved = await httpExtension(upload.client).uploadAttachment?.(
      "t1",
      file,
    );
    expect(upload.calls[0]?.url).toBe("https://host.example/api/attachments");
    expect(upload.calls[0]?.init.method).toBe("POST");
    expect(headerValue(upload.calls[0]?.init, "content-type")).toBeUndefined();
    const body = upload.calls[0]?.init.body as FormData;
    expect(body).toBeInstanceOf(FormData);
    expect(String(body.get("thread_id"))).toBe("t1");
    expect((body.get("file") as File).name).toBe("note.txt");
    expect(saved?.attachment_id).toBe("att-1");

    const expected = new Blob(["bytes"], { type: "image/png" });
    const download = captureBlob(expected);
    const blob = await httpExtension(download.client).getAttachment?.("att-1");
    expect(download.calls[0]?.url).toBe(
      "https://host.example/api/attachments/att-1",
    );
    expect(headerValue(download.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(blob).toBe(expected);
  });

  // REQ-006/AC-006: the bounded recent-thread read uses the shared DTO shape.
  it("http_client_lists_recent_threads_with_optional_limit", async () => {
    const threads = [thread("t-recent-1", "p1"), thread("t-recent-2", "p2")];
    type RecentReader = {
      listRecentThreads(limit?: number): Promise<Thread[]>;
    };

    const limited = captureHttp({ threads });
    const limitedClient = limited.client as unknown as RecentReader;
    await expect(limitedClient.listRecentThreads(2)).resolves.toEqual(threads);
    expect(limited.calls[0]?.url).toBe(
      "https://host.example/api/recent-threads?limit=2",
    );
    expect(limited.calls[0]?.init.method).toBe("GET");

    const unlimited = captureHttp({ threads });
    const unlimitedClient = unlimited.client as unknown as RecentReader;
    await expect(unlimitedClient.listRecentThreads()).resolves.toEqual(threads);
    expect(unlimited.calls[0]?.url).toBe(
      "https://host.example/api/recent-threads",
    );
    expect(unlimited.calls[0]?.init.method).toBe("GET");
  });

  // REQ-006/AC-006: the recent-thread query is host- and limit-scoped.
  it("thread_keys_recent_is_host_and_limit_scoped", async () => {
    const threads = [thread("t-recent-1", "p1")];
    const { client } = captureHttp({ threads });
    const definition = threadKeys.recent("hostA", 8, client);
    expect(definition.queryKey).toEqual(["hostA", "thread", "recent", 8]);
    await expect(definition.queryFn()).resolves.toEqual(threads);
  });

  it("new_query_keys_are_host_scoped_and_distinct", () => {
    function keyFor(name: string, args: unknown[]): unknown[] {
      const group = (clientQueries as unknown as Record<string, unknown>)[name];
      const record = group as Record<string, unknown> | undefined;
      const factory = record?.list ?? record?.all;
      if (typeof factory !== "function") {
        throw new Error(`${name} key factory is missing`);
      }
      const value = (factory as (...values: unknown[]) => unknown)(...args);
      const key = Array.isArray(value)
        ? value
        : (value as { queryKey?: unknown } | undefined)?.queryKey;
      if (!Array.isArray(key)) {
        throw new Error(`${name} query key is missing`);
      }
      return key;
    }

    const cases: Array<{
      name: string;
      domain: string;
      args: unknown[];
    }> = [
      {
        name: "workspaceKeys",
        domain: "workspace",
        args: ["hostA", "p1", "ws1"],
      },
      { name: "diffKeys", domain: "diff", args: ["hostA", "p1", "ws1"] },
      { name: "checkpointKeys", domain: "checkpoint", args: ["hostA", "t1"] },
      {
        name: "quickActionKeys",
        domain: "quick",
        args: ["hostA", "p1", "ws1"],
      },
      {
        name: "attachmentKeys",
        domain: "attachment",
        args: ["hostA", "t1"],
      },
    ];
    for (const { name, domain, args } of cases) {
      const key = keyFor(name, args);
      expect(key[0], name).toBe("hostA");
      expect(String(key[1]).toLowerCase(), name).toContain(domain);
      for (const id of args.slice(1)) {
        expect(key, name).toContain(id);
      }
      expect(keyFor(name, ["hostB", ...args.slice(1)]), name).not.toEqual(key);
      const last = args[args.length - 1];
      expect(
        keyFor(name, [...args.slice(0, -1), `${String(last)}-2`]),
        name,
      ).not.toEqual(key);
    }
  });

  type HostRecord = Record<string, unknown>;
  type StoreExtension = BraidStoreApi & {
    applyQueueReorder?: (hostId: string, result: QueueReorderResult) => void;
    setQueueReorder?: (hostId: string, result: QueueReorderResult) => void;
    applyCommandResult?: (
      hostId: string,
      method: string,
      result: unknown,
    ) => void;
    applyRpcResult?: (hostId: string, method: string, result: unknown) => void;
    applyResult?: (hostId: string, method: string, result: unknown) => void;
    setQuickActions?: (
      hostId: string,
      workspaceId: string,
      value: QuickActionsResponse,
    ) => void;
    applyQuickActions?: (
      hostId: string,
      workspaceId: string,
      value: QuickActionsResponse,
    ) => void;
    setPreferences?: (value: Record<string, unknown>) => void;
    setUiPreferences?: (value: Record<string, unknown>) => void;
    setLayoutPreferences?: (value: unknown) => void;
    setDrawerPreferences?: (value: unknown) => void;
    setDiffPreferences?: (value: unknown) => void;
  };

  function hostRecord(store: BraidStoreApi): HostRecord {
    return (store.getState().hosts.hostA ?? {}) as HostRecord;
  }

  function hostSlice(store: BraidStoreApi, name: string): HostRecord {
    const value = hostRecord(store)[name];
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      throw new Error(`${name} slice is missing`);
    }
    return value as HostRecord;
  }

  function versionOf(value: unknown): unknown {
    if (typeof value === "number") return value;
    if (value && typeof value === "object") {
      return (value as { version?: unknown }).version;
    }
    return undefined;
  }

  function applyQueueReorder(
    store: BraidStoreApi,
    result: QueueReorderResult,
  ): void {
    const extended = store as StoreExtension;
    const direct = extended.applyQueueReorder ?? extended.setQueueReorder;
    if (typeof direct === "function") {
      direct.call(store, "hostA", result);
      return;
    }
    const generic =
      extended.applyCommandResult ??
      extended.applyRpcResult ??
      extended.applyResult;
    if (typeof generic === "function") {
      generic.call(store, "hostA", "queued_turn_reorder", result);
      return;
    }
    throw new Error("queue reorder reducer is missing");
  }

  // REQ-010/AC-017/AC-019: workspace and watcher events land in per-host slices.
  it("store_workspace_updated_and_files_changed_slices", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "workspace_updated",
        workspace: workspaceFixture("ws1"),
      }),
    );
    expect(hostSlice(store, "workspacesByProject").p1).toContainEqual(
      workspaceFixture("ws1"),
    );

    // U3: a workspace event carries the merge conflict mark and clears it again.
    const conflict = {
      ...workspaceFixture("ws1"),
      merge_conflict: { target_branch: "main", at: 123 },
    };
    store.applyEvent(
      "hostA",
      envelope(2, "t1", { type: "workspace_updated", workspace: conflict }),
    );
    const marked = (
      hostSlice(store, "workspacesByProject").p1 as Workspace[]
    ).find((item) => item.workspace_id === "ws1");
    expect(marked?.merge_conflict).toEqual({
      target_branch: "main",
      at: 123,
    });
    store.applyEvent(
      "hostA",
      envelope(3, "t1", {
        type: "workspace_updated",
        workspace: { ...conflict, merge_conflict: null },
      }),
    );
    const cleared = (
      hostSlice(store, "workspacesByProject").p1 as Workspace[]
    ).find((item) => item.workspace_id === "ws1");
    expect(cleared?.merge_conflict ?? null).toBeNull();

    const before = { ...hostRecord(store) };
    delete before.fileChangesVersionByWorkspace;
    store.applyEvent(
      "hostA",
      envelope(0, "t1", {
        type: "workspace_files_changed",
        workspace_id: "ws1",
      }),
    );
    const after = { ...hostRecord(store) };
    const versions = after.fileChangesVersionByWorkspace as
      | Record<string, unknown>
      | undefined;
    expect(versions, "fileChangesVersionByWorkspace").toBeDefined();
    expect(versionOf(versions?.ws1)).toBeDefined();
    delete after.fileChangesVersionByWorkspace;
    expect(after).toEqual(before);
  });

  // REQ-003: checkpoint events populate the thread slice and soft-rollback turns.
  it("store_checkpoint_events_mark_rolled_back_turns", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "checkpoint_created",
        checkpoint: checkpointFixture("cp1", "t1"),
      }),
    );
    expect(
      JSON.stringify(hostSlice(store, "checkpointsByThread").t1),
    ).toContain("cp1");
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "turn_completed",
        turn: turn("turn-1", "t1", 1, "completed"),
      }),
    );
    const before = JSON.stringify(hostSlice(store, "checkpointsByThread"));
    store.applyEvent(
      "hostA",
      envelope(3, "t1", {
        type: "checkpoint_restored",
        thread_id: "t1",
        restore_mode: "files_and_conversation",
        rolled_back_turn_ids: ["turn-1"],
        restored_turn_ids: [],
      }),
    );
    expect(JSON.stringify(hostSlice(store, "checkpointsByThread"))).not.toBe(
      before,
    );
    const rolled = (hostRecord(store).turnsByThread as Record<string, Turn[]>)
      .t1?.[0];
    expect(rolled?.rolled_back_at ?? null).not.toBeNull();
    expect(rolled?.rolled_back_by_checkpoint_id ?? null).not.toBeNull();
  });

  // REQ-009: turn edits, reorders and queue changes keep dense positions.
  it("store_queue_mutations_update_positions", () => {
    const store = createBraidStore();
    const queued = ["q1", "q2", "q3"].map((id, index) => ({
      ...turn(id, "t1", index + 1, "queued" as const),
      queue_position: index + 1,
    }));
    for (const item of queued) {
      store.applyEvent(
        "hostA",
        envelope(item.ordinal, "t1", { type: "turn_queued", turn: item }),
      );
    }
    store.applyEvent(
      "hostA",
      envelope(4, "t1", {
        type: "turn_updated",
        turn: {
          ...queued[1],
          user_message: { text: "edited", attachments: [] },
        },
      }),
    );
    applyQueueReorder(store, {
      thread_id: "t1",
      queued_turns: [queued[2], queued[1], queued[0]],
    });
    const rows =
      (hostRecord(store).queuedTurns as Record<string, Turn[]>).t1 ?? [];
    expect(rows.map((item) => item.turn_id)).toEqual(["q3", "q2", "q1"]);
    expect(rows.map((item) => item.queue_position)).toEqual([1, 2, 3]);
    expect(rows.find((item) => item.turn_id === "q2")?.user_message.text).toBe(
      "edited",
    );

    store.applyEvent(
      "hostA",
      envelope(5, "t1", {
        type: "queue_changed",
        thread_id: "t1",
        queue_held: true,
        queued_turn_ids: ["q1", "q3"],
      }),
    );
    const next =
      (hostRecord(store).queuedTurns as Record<string, Turn[]>).t1 ?? [];
    expect(next.map((item) => item.turn_id)).toEqual(["q1", "q3"]);
    expect(
      (hostRecord(store).threads as Thread[]).find(
        (item) => item.thread_id === "t1",
      )?.queue_held,
    ).toBe(true);
  });

  // U3: `queue_changed` ids are the authoritative live count, even for an unknown turn row.
  it("store_queue_changed_sets_queued_count_from_ids", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", { type: "thread_created", thread: thread("t1") }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "turn_queued",
        turn: { ...turn("q1", "t1", 1, "queued"), queue_position: 1 },
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(3, "t1", {
        type: "queue_changed",
        thread_id: "t1",
        queue_held: true,
        queued_turn_ids: ["q1", "q-unknown"],
      }),
    );
    const row = (hostRecord(store).threads as Thread[]).find(
      (item) => item.thread_id === "t1",
    );
    expect(row?.queue_held).toBe(true);
    // The count follows the ids length; the unknown turn row still has no Turn entry.
    expect(row?.queued_count).toBe(2);
    expect(
      ((hostRecord(store).queuedTurns as Record<string, Turn[]>).t1 ?? []).map(
        (item) => item.turn_id,
      ),
    ).toEqual(["q1"]);

    // A placeholder row created from the same event carries the same count.
    store.applyEvent(
      "hostA",
      envelope(4, "t2", {
        type: "queue_changed",
        thread_id: "t2",
        queue_held: true,
        queued_turn_ids: ["q1", "q2", "q3"],
      }),
    );
    const placeholder = (hostRecord(store).threads as Thread[]).find(
      (item) => item.thread_id === "t2",
    );
    expect(placeholder?.project_id).toBe("");
    expect(placeholder?.queue_held).toBe(true);
    expect(placeholder?.queued_count).toBe(3);
  });

  it("store_keeps_queued_count_from_thread_snapshot", () => {
    const store = createBraidStore();
    setThreads(store, "hostA", "p1", [{ ...thread("t1"), queued_count: 2 }]);
    expect(
      (hostState(store)?.threads ?? []).find((t) => t.thread_id === "t1")
        ?.queued_count,
    ).toBe(2);

    store.applySnapshot("hostA", "t2", {
      thread: { ...thread("t2"), queued_count: 3 },
      turns: [],
      queued_turns: [],
      approvals: [],
      committed_seq: 1,
      hot: null,
    });
    expect(
      (hostState(store)?.threads ?? []).find((t) => t.thread_id === "t2")
        ?.queued_count,
    ).toBe(3);
  });

  // REQ-005/AC-020: workspace approvals, including cancelled ones, stay visible.
  it("store_action_approval_requests_and_cancellations", () => {
    const store = createBraidStore();
    const pending = approvalFixture("ap1", "ws1");
    store.applyEvent(
      "hostA",
      envelope(1, "ws1", {
        type: "action_approval_requested",
        approval: pending,
        workspace_id: "ws1",
      }),
    );
    expect(hostSlice(store, "actionApprovalsByWorkspace").ws1).toContainEqual(
      pending,
    );
    store.applyEvent(
      "hostA",
      envelope(2, "ws1", {
        type: "action_approval_resolved",
        approval: approvalFixture("ap1", "ws1", "allowed_once"),
        workspace_id: "ws1",
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(3, "ws1", {
        type: "action_approval_resolved",
        approval: approvalFixture("ap2", "ws1", "cancelled"),
        workspace_id: "ws1",
        pty_session_id: null,
      }),
    );
    const approvals = hostSlice(store, "actionApprovalsByWorkspace").ws1 as
      | ActionApproval[]
      | undefined;
    expect(approvals?.find((item) => item.approval_id === "ap1")?.status).toBe(
      "allowed_once",
    );
    expect(approvals?.find((item) => item.approval_id === "ap2")?.status).toBe(
      "cancelled",
    );
  });

  // REQ-011/AC-020: Quick Action refresh has a dedicated workspace slice.
  it("store_quick_actions_updated_refreshes_slice", () => {
    const store = createBraidStore();
    const extended = store as StoreExtension;
    const setter = extended.setQuickActions ?? extended.applyQuickActions;
    if (typeof setter === "function") {
      setter.call(store, "hostA", "ws1", quickActionsFixture("ws1"));
    }
    store.applyEvent(
      "hostA",
      envelope(1, "ws1", {
        type: "quick_actions_updated",
        workspace_id: "ws1",
      }),
    );
    const stored = hostSlice(store, "quickActionsByWorkspace").ws1;
    expect(stored).toBeDefined();
    if (typeof setter === "function") {
      expect(JSON.stringify(stored)).toContain("build");
    }
  });

  // REQ-010/AC-017: only non-sensitive preferences reach localStorage.
  it("store_persists_layout_drawer_and_diff_preferences_without_tokens", () => {
    const store = createBraidStore();
    const extended = store as StoreExtension;
    const combined = extended.setPreferences ?? extended.setUiPreferences;
    const prefs = {
      layout: { sidebarPercent: 20, threadPercent: 25 },
      drawer: { open: true, tab: "diff" },
      diff: { view: "split", wrap: false },
    };
    if (typeof combined === "function") {
      combined.call(store, prefs);
    } else {
      extended.setLayoutPreferences?.call(store, prefs.layout);
      extended.setDrawerPreferences?.call(store, prefs.drawer);
      extended.setDiffPreferences?.call(store, prefs.diff);
    }
    const raw = window.localStorage.getItem("braid.preferences");
    expect(raw).not.toBeNull();
    const serialized = raw ?? "";
    expect(serialized).toContain("sidebarPercent");
    expect(serialized).toContain("split");
    const lowered = serialized.toLowerCase();
    expect(lowered).not.toContain("token");
    expect(lowered).not.toContain("auth");
    expect(lowered).not.toContain("secret");
  });

  type PtyLike = {
    status?: unknown;
    getStatus?: () => unknown;
    resize?: (...args: unknown[]) => void;
    close?: () => void;
    disconnect?: () => void;
  };

  class FakePtyWebSocket {
    static instances: FakePtyWebSocket[] = [];
    readonly sent: unknown[] = [];
    binaryType = "blob";
    onopen?: () => void;
    onmessage?: (event: { data: unknown }) => void;
    onclose?: () => void;

    constructor(
      readonly url: string,
      readonly protocols?: string | string[],
    ) {
      FakePtyWebSocket.instances.push(this);
    }

    send(data: unknown): void {
      this.sent.push(data);
    }

    close(): void {
      this.onclose?.();
    }

    open(): void {
      this.onopen?.();
    }

    deliver(data: unknown): void {
      this.onmessage?.({ data });
    }
  }

  function bytesOf(value: unknown): number[] {
    if (value instanceof Uint8Array) return Array.from(value);
    if (value instanceof ArrayBuffer) {
      return Array.from(new Uint8Array(value));
    }
    return Array.isArray(value) ? (value as number[]) : [];
  }

  function lastFrame(
    socket: FakePtyWebSocket | undefined,
  ): Record<string, unknown> | undefined {
    if (!socket || socket.sent.length === 0) return undefined;
    const raw = socket.sent[socket.sent.length - 1];
    if (typeof raw !== "string") return undefined;
    try {
      return JSON.parse(raw) as Record<string, unknown>;
    } catch {
      return undefined;
    }
  }

  function ptyStatus(client: PtyLike): unknown {
    if (client.status !== undefined) return client.status;
    return typeof client.getStatus === "function"
      ? client.getStatus()
      : undefined;
  }

  // REQ-006/REQ-011: /ws/pty carries auth subprotocols, binary I/O and control frames.
  it("pty_client_streams_binary_frames_and_control_messages", async () => {
    const globals = globalThis as unknown as { WebSocket?: unknown };
    const original = globals.WebSocket;
    FakePtyWebSocket.instances.length = 0;
    globals.WebSocket = FakePtyWebSocket;
    try {
      const exported = (clientIndex as unknown as Record<string, unknown>)
        .PtyClient;
      if (typeof exported !== "function") {
        throw new Error("PtyClient is not exported by the client runtime");
      }
      const PtyClient = exported as new (
        options: Record<string, unknown>,
      ) => PtyLike;
      const bytes = vi.fn();
      const exit = vi.fn();
      const error = vi.fn();
      const options = {
        baseUrl: "wss://host.example",
        url: "wss://host.example/ws/pty/s1",
        wsUrl: "wss://host.example/ws/pty/s1",
        sessionId: "s1",
        token: "device-token",
        onBytes: bytes,
        onData: bytes,
        onBinary: bytes,
        onExit: exit,
        onError: error,
      };
      const client = new PtyClient(options);
      const socket = FakePtyWebSocket.instances[0];
      expect(socket?.url).toContain("/ws/pty/s1");
      const protocols = String(socket?.protocols);
      expect(protocols).toContain("braid.v1");
      expect(protocols).toContain("auth.device-token");
      expect(ptyStatus(client)).toBeDefined();

      socket?.open();
      socket?.deliver(new Uint8Array([1, 2, 3]));
      expect(bytes).toHaveBeenCalled();
      expect(bytesOf(bytes.mock.calls[0]?.[0])).toEqual([1, 2, 3]);

      const resize = client.resize;
      expect(typeof resize, "PtyClient.resize").toBe("function");
      try {
        resize?.call(client, 100, 40);
      } catch {
        // Implementations may prefer a single size object; retried below.
      }
      let frame = lastFrame(socket);
      if (frame?.type !== "resize" || frame.cols !== 100 || frame.rows !== 40) {
        resize?.call(client, { cols: 100, rows: 40 });
        frame = lastFrame(socket);
      }
      expect(frame).toMatchObject({ type: "resize", cols: 100, rows: 40 });

      socket?.deliver(JSON.stringify({ type: "exit", exit_code: 7 }));
      expect(exit).toHaveBeenCalled();
      const exitArg = exit.mock.calls[0]?.[0];
      expect(
        exitArg === 7 ||
          (exitArg !== null &&
            typeof exitArg === "object" &&
            "exit_code" in exitArg &&
            exitArg.exit_code === 7),
      ).toBe(true);

      socket?.deliver(
        JSON.stringify({
          type: "error",
          code: "validation_failed",
          message: "bad resize",
        }),
      );
      expect(error).toHaveBeenCalled();
      const errorArg = error.mock.calls[0]?.[0];
      const errorText =
        JSON.stringify(errorArg) +
        String((errorArg as { message?: unknown })?.message ?? "");
      expect(errorText).toContain("bad resize");
      expect(errorText).toContain("validation_failed");

      const close = client.close ?? client.disconnect;
      close?.call(client);
      expect(ptyStatus(client)).toBe("closed");

      new PtyClient({ ...options, sessionId: "s2", token: undefined });
      const second = FakePtyWebSocket.instances[1];
      expect(String(second?.protocols)).toContain("braid.v1");
      expect(String(second?.protocols)).not.toContain("auth.");
    } finally {
      globals.WebSocket = original;
    }
  });

  // AC-001: terminal keyboard input leaves the socket as a single binary frame.
  type FrameKind = "string" | "uint8array" | "arraybuffer" | "blob" | "other";

  async function describeFrame(
    value: unknown,
  ): Promise<{ kind: FrameKind; bytes: number[] }> {
    if (typeof value === "string") {
      return { kind: "string", bytes: [] };
    }
    if (value instanceof Uint8Array) {
      return { kind: "uint8array", bytes: Array.from(value) };
    }
    if (value instanceof ArrayBuffer) {
      return {
        kind: "arraybuffer",
        bytes: Array.from(new Uint8Array(value)),
      };
    }
    if (typeof Blob !== "undefined" && value instanceof Blob) {
      return {
        kind: "blob",
        bytes: Array.from(new Uint8Array(await value.arrayBuffer())),
      };
    }
    return { kind: "other", bytes: [] };
  }

  it("pty_send_input_encodes_text_as_one_binary_frame", async () => {
    const globals = globalThis as unknown as { WebSocket?: unknown };
    const original = globals.WebSocket;
    FakePtyWebSocket.instances.length = 0;
    globals.WebSocket = FakePtyWebSocket;
    try {
      const client = new PtyClient({
        url: "wss://host.example/ws/pty/s1",
        sessionId: "s1",
      });
      const socket = FakePtyWebSocket.instances[0];
      const text = "echo hello";
      client.sendInput(text);

      expect(socket?.sent).toHaveLength(1);
      const frame = await describeFrame(socket?.sent[0]);
      expect(
        frame.kind,
        "input frame must be binary, never a text frame",
      ).not.toBe("string");
      expect(frame.kind, "input frame must carry bytes").not.toBe("other");
      expect(frame.bytes).toEqual(Array.from(new TextEncoder().encode(text)));
    } finally {
      globals.WebSocket = original;
    }
  });

  it("pty_send_input_ignores_empty_string_and_empty_typed_array", () => {
    const globals = globalThis as unknown as { WebSocket?: unknown };
    const original = globals.WebSocket;
    FakePtyWebSocket.instances.length = 0;
    globals.WebSocket = FakePtyWebSocket;
    try {
      const client = new PtyClient({
        url: "wss://host.example/ws/pty/s1",
        sessionId: "s1",
      });
      const socket = FakePtyWebSocket.instances[0];
      client.sendInput("");
      client.sendInput(new Uint8Array(0));
      client.sendInput(new ArrayBuffer(0));
      expect(socket?.sent ?? []).toHaveLength(0);
    } finally {
      globals.WebSocket = original;
    }
  });

  it("pty_send_input_forwards_binary_payloads_as_binary_frames", async () => {
    const globals = globalThis as unknown as { WebSocket?: unknown };
    const original = globals.WebSocket;
    FakePtyWebSocket.instances.length = 0;
    globals.WebSocket = FakePtyWebSocket;
    try {
      const client = new PtyClient({
        url: "wss://host.example/ws/pty/s1",
        sessionId: "s1",
      });
      const socket = FakePtyWebSocket.instances[0];
      const view = new Uint8Array([0x00, 0xff, 0x41]);
      const buffer = new Uint8Array([1, 2, 3]).buffer;
      client.sendInput(view);
      client.sendInput(buffer);

      expect(socket?.sent).toHaveLength(2);
      const first = await describeFrame(socket?.sent[0]);
      expect(first.kind).not.toBe("string");
      expect(first.bytes).toEqual([0, 255, 65]);
      const second = await describeFrame(socket?.sent[1]);
      expect(second.kind).not.toBe("string");
      expect(second.bytes).toEqual([1, 2, 3]);
    } finally {
      globals.WebSocket = original;
    }
  });

  // AC-006: an uploaded attachment is visible in the thread slice immediately.
  it("store_add_attachment_is_immediate_and_host_thread_scoped", () => {
    const store = createBraidStore();
    const extended = store as BraidStoreApi & {
      addAttachment?: (
        hostId: string,
        threadId: string,
        attachment: AttachmentInfo,
      ) => void;
    };
    if (typeof extended.addAttachment !== "function") {
      throw new Error("store.addAttachment is not implemented");
    }
    const notifications: number[] = [];
    const unsubscribe = store.subscribe(() => {
      notifications.push(1);
    });
    const attachment = attachmentFixture("att-1", "t1");
    extended.addAttachment("hostA", "t1", attachment);

    expect(notifications.length).toBeGreaterThan(0);
    expect(hostState(store, "hostA")?.attachmentsByThread.t1).toEqual([
      attachment,
    ]);
    expect(hostState(store, "hostA")?.attachmentsByThread.t2 ?? []).toEqual([]);
    expect(hostState(store, "hostB")?.attachmentsByThread.t1 ?? []).toEqual([]);
    unsubscribe();
  });

  // AC-006: checkpoint_created backfills the matching turn without losing fields.
  it("store_checkpoint_created_backfills_matching_turn", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "turn_started",
        turn: {
          ...turn("turn-1", "t1", 1, "running"),
          user_message: { text: "keep me", attachments: [] },
        },
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "checkpoint_created",
        checkpoint: checkpointFixture("cp-1", "t1"),
      }),
    );

    const saved = hostState(store)?.turnsByThread.t1?.[0];
    expect(saved?.checkpoint_id).toBe("cp-1");
    expect(saved?.user_message.text).toBe("keep me");
    expect(saved?.ordinal).toBe(1);
    expect(saved?.turn_id).toBe("turn-1");
    expect(
      hostState(store)?.checkpointsByThread.t1?.checkpoints.map(
        (item) => item.checkpoint_id,
      ),
    ).toContain("cp-1");
  });

  // AC-006: terminal turn events return the thread badge to idle without seq loss.
  it("store_terminal_turn_events_sync_thread_status_and_keep_watermark", () => {
    const cases: Array<{
      label: string;
      status: TurnStatus;
      allowed: ThreadStatus[];
    }> = [
      { label: "completed", status: "completed", allowed: ["idle"] },
      { label: "failed", status: "failed", allowed: ["idle", "error"] },
      {
        label: "cancelled",
        status: "cancelled",
        allowed: ["idle", "interrupted"],
      },
    ];
    for (const { label, status, allowed } of cases) {
      const store = createBraidStore();
      store.applyEvent(
        "hostA",
        envelope(1, "t1", {
          type: "thread_created",
          thread: { ...thread("t1"), status: "working" },
        }),
      );
      store.applyEvent(
        "hostA",
        envelope(2, "t1", {
          type: "thread_updated",
          thread: { ...thread("t1"), status: "waiting_approval" },
        }),
      );
      expect(
        hostState(store)?.threads.find((item) => item.thread_id === "t1")
          ?.status,
        label,
      ).toBe("waiting_approval");

      store.applyEvent(
        "hostA",
        envelope(3, "t1", {
          type: status === "completed" ? "turn_completed" : "turn_updated",
          turn: turn("turn-1", "t1", 1, status),
        }),
      );
      const current = hostState(store)?.threads.find(
        (item) => item.thread_id === "t1",
      )?.status;
      expect(allowed, label).toContain(current);
      expect(hostState(store)?.lastSeqByThread.t1, label).toBe(3);
    }
  });

  it("store_deleting_a_queued_turn_removes_it_without_touching_thread_run_state", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_created",
        thread: { ...thread("t1"), status: "working" },
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "turn_queued",
        turn: turn("turn-2", "t1", 2, "queued"),
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(3, "t1", {
        type: "queue_changed",
        thread_id: "t1",
        queue_held: false,
        queued_turn_ids: ["turn-2"],
      }),
    );
    // Deleting a queued message removes it from the queue and the turn list
    // without changing the thread's live run.
    store.applyEvent(
      "hostA",
      envelope(4, "t1", {
        type: "queue_changed",
        thread_id: "t1",
        queue_held: false,
        queued_turn_ids: [],
      }),
    );

    const state = hostState(store);
    expect(state?.threads.find((item) => item.thread_id === "t1")?.status).toBe(
      "working",
    );
    expect(state?.queuedTurns.t1).toEqual([]);
    expect(state?.turnsByThread.t1 ?? []).toEqual([]);
  });

  // AC-010: diff keys encode every query parameter behind a stable prefix.
  it("diff_keys_list_separates_parameters_and_preserves_prefix", () => {
    const keyOf = (
      params: Parameters<typeof diffKeys.list>[3] = {},
    ): unknown[] =>
      (
        diffKeys.list("hostA", "p1", "ws1", params) as {
          queryKey: unknown[];
        }
      ).queryKey;

    const base = keyOf();
    expect(base.slice(0, 5)).toEqual(["hostA", "diff", "list", "p1", "ws1"]);
    const prefix = diffKeys.all("hostA", "p1", "ws1") as unknown[];
    expect(base.slice(0, prefix.length)).toEqual(prefix);

    const variants = [
      keyOf({ checkpoint_id: "cp1" }),
      keyOf({ base_ref: "HEAD~1" }),
      keyOf({ file_path: "src/a.ts" }),
      keyOf({ limit: 20 }),
      keyOf({ cursor: "5" }),
      keyOf({ checkpoint_id: "cp1", limit: 20 }),
    ];
    for (const [index, variant] of variants.entries()) {
      expect(variant.slice(0, 5), `variant ${index} keeps the prefix`).toEqual(
        base.slice(0, 5),
      );
    }
    const all = [base, ...variants];
    for (let i = 0; i < all.length; i++) {
      for (let j = i + 1; j < all.length; j++) {
        expect(all[j], `keys ${i} and ${j} must differ`).not.toEqual(all[i]);
      }
    }
    expect(
      keyOf({ limit: undefined }),
      "explicitly omitted limit must not equal a real limit",
    ).not.toEqual(keyOf({ limit: 20 }));
  });

  // REQ-006/AC-009: a workspace file is one authenticated, path-encoded GET
  // whose response blob carries the host's content type.
  it("http_client_gets_workspace_file_blob_with_content_type_and_errors", async () => {
    type WorkspaceFileReader = {
      getWorkspaceFile(workspaceId: string, path: string): Promise<Blob>;
    };

    const pngType = "image/png";
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const calls: FetchCall[] = [];
    const pngClient = new HttpClient({
      baseUrl: "https://host.example",
      token: "device-token",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
        return {
          ok: true,
          status: 200,
          headers: {
            get: (name: string) =>
              name.toLowerCase() === "content-type" ? pngType : null,
          },
          blob: async () => new Blob([pngBytes], { type: pngType }),
        } as unknown as Response;
      }) as typeof fetch,
    });

    const png = await (
      pngClient as unknown as WorkspaceFileReader
    ).getWorkspaceFile("ws-1", "src/assets/logo.png");
    const url = new URL(String(calls[0]?.url));
    expect(url.pathname, "workspace file route").toBe(
      "/api/workspaces/ws-1/file",
    );
    expect(url.searchParams.get("path"), "decoded path parameter").toBe(
      "src/assets/logo.png",
    );
    expect(String(calls[0]?.url), "path separators are url-encoded").toContain(
      "path=src%2Fassets%2Flogo.png",
    );
    expect(calls[0]?.init.method).toBe("GET");
    expect(headerValue(calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(png.type, "blob keeps the response content type").toBe(pngType);
    expect(png.size).toBe(pngBytes.length);

    const failure = captureHttpStatus(404, {
      code: "not_found",
      message: "Workspace file not found",
      detail: null,
    });
    const error = await (failure.client as unknown as WorkspaceFileReader)
      .getWorkspaceFile("ws-1", "missing.txt")
      .catch((cause: unknown) => cause);
    expect(error).toBeInstanceOf(Error);
    expect(error).toMatchObject({
      code: "not_found",
      message: "Workspace file not found",
      status: 404,
    });
    const failureUrl = new URL(String(failure.calls[0]?.url));
    expect(failureUrl.pathname).toBe("/api/workspaces/ws-1/file");
    expect(failureUrl.searchParams.get("path")).toBe("missing.txt");
  });

  // A project-root file is one authenticated, path-encoded GET whose blob keeps
  // the host content type and whose refusals surface as HttpError.
  it("http_client_gets_project_file_blob_with_content_type_and_errors", async () => {
    type ProjectFileReader = {
      getProjectFile(projectId: string, path: string): Promise<Blob>;
    };

    const pngType = "image/png";
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
    const calls: FetchCall[] = [];
    const pngClient = new HttpClient({
      baseUrl: "https://host.example",
      token: "device-token",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
        return {
          ok: true,
          status: 200,
          headers: {
            get: (name: string) =>
              name.toLowerCase() === "content-type" ? pngType : null,
          },
          blob: async () => new Blob([pngBytes], { type: pngType }),
        } as unknown as Response;
      }) as typeof fetch,
    });

    const png = await (
      pngClient as unknown as ProjectFileReader
    ).getProjectFile("p-1", "src/assets/logo.png");
    const url = new URL(String(calls[0]?.url));
    expect(url.pathname, "project file route").toBe("/api/projects/p-1/file");
    expect(url.searchParams.get("path"), "decoded path parameter").toBe(
      "src/assets/logo.png",
    );
    expect(
      String(calls[0]?.url),
      "project id and path are url-encoded",
    ).toContain("/api/projects/p-1/file?path=src%2Fassets%2Flogo.png");
    expect(calls[0]?.init.method).toBe("GET");
    expect(headerValue(calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(png.type, "blob keeps the response content type").toBe(pngType);
    expect(png.size).toBe(pngBytes.length);

    const failures: Array<{
      status: number;
      code: "forbidden" | "payload_too_large" | "not_found";
      message: string;
    }> = [
      { status: 403, code: "forbidden", message: "Path escapes project root" },
      {
        status: 413,
        code: "payload_too_large",
        message: "Preview is limited to 2097152 bytes",
      },
      { status: 404, code: "not_found", message: "Project not found" },
    ];
    for (const failure of failures) {
      const captured = captureHttpStatus(failure.status, {
        code: failure.code,
        message: failure.message,
        detail: null,
      });
      const error = await (captured.client as unknown as ProjectFileReader)
        .getProjectFile("p-1", "missing.txt")
        .catch((cause: unknown) => cause);
      expect(error).toBeInstanceOf(Error);
      expect(error).toMatchObject({
        code: failure.code,
        message: failure.message,
        status: failure.status,
      });
      const failureUrl = new URL(String(captured.calls[0]?.url));
      expect(failureUrl.pathname).toBe("/api/projects/p-1/file");
      expect(failureUrl.searchParams.get("path")).toBe("missing.txt");
    }
  });

  it("http_client_gets_external_artifact_blob_by_absolute_path", async () => {
    type FsFileReader = {
      getFsFile(path: string): Promise<Blob>;
    };
    const calls: FetchCall[] = [];
    const client = new HttpClient({
      baseUrl: "https://host.example",
      token: "device-token",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
        return {
          ok: true,
          status: 200,
          headers: {
            get: (name: string) =>
              name.toLowerCase() === "content-type"
                ? "text/plain; charset=utf-8"
                : null,
          },
          blob: async () =>
            new Blob(["# report"], { type: "text/plain; charset=utf-8" }),
        } as unknown as Response;
      }) as typeof fetch,
    });

    const blob = await (client as unknown as FsFileReader).getFsFile(
      "/Users/me/报告.md",
    );
    const url = new URL(String(calls[0]?.url));
    expect(url.pathname).toBe("/api/fs/file");
    expect(url.searchParams.get("path")).toBe("/Users/me/报告.md");
    expect(calls[0]?.init.method).toBe("GET");
    expect(headerValue(calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(blob.type).toBe("text/plain; charset=utf-8");
  });
});

// --- federation / ecosystem client bindings -------------------------------

type FederationFixture = Record<string, unknown>;

function hostSummary(hostId: string): FederationFixture {
  return {
    host_id: hostId,
    display_name: hostId,
    kind: "remote_headless",
    enabled: true,
  };
}

function captureHttpStatus(
  status: number,
  body: unknown,
): { client: HttpClient; calls: FetchCall[] } {
  const calls: FetchCall[] = [];
  const client = new HttpClient({
    baseUrl: "https://host.example",
    token: "device-token",
    fetchImpl: (async (url: string, init?: RequestInit) => {
      calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
      return jsonResponse(status, body);
    }) as typeof fetch,
  });
  return { client, calls };
}

function pathOf(url: string | undefined): string {
  return new URL(String(url)).pathname;
}

function rpcStatus(client: RpcClient): string | undefined {
  const extended = client as unknown as {
    status?: string;
    getStatus?: () => string;
  };
  return extended.status ?? extended.getStatus?.();
}

describe("client runtime federation bindings", () => {
  it("http_client_remote_host_registry_uses_host_routes", async () => {
    const list = captureHttp({ hosts: [hostSummary("host-1")] });
    await expect(list.client.listHosts()).resolves.toEqual([
      hostSummary("host-1"),
    ]);
    expect(pathOf(list.calls[0]?.url)).toBe("/api/hosts");
    expect(list.calls[0]?.init.method).toBe("GET");
    expect(headerValue(list.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const createRequest = {
      display_name: "Remote",
      base_url: "https://remote.example",
      token: "pair-token",
    };
    const create = captureHttp(hostSummary("host-2"));
    await expect(create.client.createHost(createRequest)).resolves.toEqual(
      hostSummary("host-2"),
    );
    expect(pathOf(create.calls[0]?.url)).toBe("/api/hosts");
    expect(create.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(create.calls[0]?.init.body))).toEqual(
      createRequest,
    );
    expect(headerValue(create.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const updateRequest = { display_name: "Renamed", enabled: false };
    const update = captureHttp(hostSummary("host-1"));
    await update.client.updateHost("host-1", updateRequest);
    expect(pathOf(update.calls[0]?.url)).toBe("/api/hosts/host-1");
    expect(update.calls[0]?.init.method).toBe("PATCH");
    expect(JSON.parse(String(update.calls[0]?.init.body))).toEqual(
      updateRequest,
    );

    const credentials = captureHttp({ token: "ephemeral-token" });
    await expect(
      credentials.client.getHostCredentials("host-1"),
    ).resolves.toMatchObject({ token: "ephemeral-token" });
    expect(pathOf(credentials.calls[0]?.url)).toBe(
      "/api/hosts/host-1/credentials",
    );
    expect(credentials.calls[0]?.init.method).toBe("POST");
    expect(headerValue(credentials.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    for (const status of [204, 200]) {
      const del = captureHttpStatus(status, undefined);
      await expect(del.client.deleteHost("host-1")).resolves.toBeUndefined();
      expect(pathOf(del.calls[0]?.url), `DELETE status ${status}`).toBe(
        "/api/hosts/host-1",
      );
      expect(del.calls[0]?.init.method, `DELETE status ${status}`).toBe(
        "DELETE",
      );
      expect(headerValue(del.calls[0]?.init, "Authorization")).toBe(
        "Bearer device-token",
      );
    }
  });

  // REQ-011/AC-020: peer credentials use a Bearer POST, never a cookie-capable GET.
  it("http_client_get_host_credentials_posts_bearer_request", async () => {
    const credentials = captureHttp({ token: "ephemeral-token" });
    await expect(
      credentials.client.getHostCredentials("host-1"),
    ).resolves.toMatchObject({ token: "ephemeral-token" });
    expect(credentials.calls[0]?.url).toBe(
      "https://host.example/api/hosts/host-1/credentials",
    );
    expect(credentials.calls[0]?.init.method).toBe("POST");
    expect(headerValue(credentials.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
  });

  // REQ-001: only credential fields actually supplied reach the PATCH body.
  it("http_client_update_host_forwards_only_supplied_credential_fields", async () => {
    const pairing = captureHttp(hostSummary("host-1"));
    await pairing.client.updateHost("host-1", {
      pairing_code: "0123456789abcdef0123",
    });
    expect(pathOf(pairing.calls[0]?.url)).toBe("/api/hosts/host-1");
    expect(pairing.calls[0]?.init.method).toBe("PATCH");
    expect(headerValue(pairing.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    expect(JSON.parse(String(pairing.calls[0]?.init.body))).toEqual({
      pairing_code: "0123456789abcdef0123",
    });

    const token = captureHttp(hostSummary("host-1"));
    await token.client.updateHost("host-1", {
      display_name: "Renamed",
      token: "token-new",
    });
    expect(JSON.parse(String(token.calls[0]?.init.body))).toEqual({
      display_name: "Renamed",
      token: "token-new",
    });

    const metadata = captureHttp(hostSummary("host-1"));
    await metadata.client.updateHost("host-1", { enabled: false });
    expect(JSON.parse(String(metadata.calls[0]?.init.body))).toEqual({
      enabled: false,
    });
  });

  it("http_client_get_project_branches_reads_the_project_branch_route", async () => {
    const response = {
      is_repository: true,
      default_branch: "main",
      branches: [
        {
          name: "main",
          is_default: true,
          last_used_at: 10,
          last_used_source: "commit",
        },
      ],
    };
    const call = captureHttp(response);
    await expect(call.client.getProjectBranches("p1")).resolves.toEqual(
      response,
    );
    expect(pathOf(call.calls[0]?.url)).toBe("/api/projects/p1/branches");
    expect(call.calls[0]?.init.method).toBe("GET");
  });

  it("http_client_binds_fs_pr_and_commit_message_routes", async () => {
    const noPath = captureHttp({ roots: ["/repo"] });
    await noPath.client.listFs();
    const noPathUrl = new URL(String(noPath.calls[0]?.url));
    expect(noPathUrl.pathname).toBe("/api/fs/list");
    expect(Array.from(noPathUrl.searchParams.keys())).toEqual([]);
    expect(noPath.calls[0]?.init.method).toBe("GET");

    const withPath = captureHttp({ entries: [] });
    await withPath.client.listFs("/repo/app");
    const withPathUrl = new URL(String(withPath.calls[0]?.url));
    expect(withPathUrl.pathname).toBe("/api/fs/list");
    expect(withPathUrl.searchParams.get("path")).toBe("/repo/app");

    const prs = captureHttp({ pull_requests: [] });
    await prs.client.listThreadPullRequests("t1");
    expect(pathOf(prs.calls[0]?.url)).toBe("/api/threads/t1/pull-requests");
    expect(prs.calls[0]?.init.method).toBe("GET");

    const sync = captureHttp({ pull_requests: [] });
    await sync.client.syncThreadPullRequests("t1");
    expect(pathOf(sync.calls[0]?.url)).toBe(
      "/api/threads/t1/pull-requests/sync",
    );
    expect(sync.calls[0]?.init.method).toBe("POST");

    const commitRequest = { workspace_id: "ws1", thread_id: "t1" };
    const commit = captureHttp({ message: "feat: add x", origin: "fast" });
    await expect(
      commit.client.generateCommitMessage("p1", commitRequest),
    ).resolves.toMatchObject({ message: "feat: add x" });
    expect(pathOf(commit.calls[0]?.url)).toBe(
      "/api/projects/p1/commit-message",
    );
    expect(commit.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(commit.calls[0]?.init.body))).toEqual(
      commitRequest,
    );
    expect(headerValue(commit.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
  });

  it("http_client_downloads_diagnostics_bytes_and_filename", async () => {
    const calls: FetchCall[] = [];
    const expected = new Blob(["diagnostic bytes"], { type: "text/plain" });
    const client = new HttpClient({
      baseUrl: "https://host.example",
      token: "device-token",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
        return {
          ok: true,
          status: 200,
          headers: {
            get: (name: string) =>
              name.toLowerCase() === "content-disposition"
                ? 'attachment; filename="braid-diagnostics.txt"'
                : null,
          },
          json: async () => {
            throw new Error("diagnostics body must not be parsed as JSON");
          },
          blob: async () => expected,
        } as unknown as Response;
      }) as typeof fetch,
    });

    const result = await client.downloadDiagnostics();
    expect(pathOf(calls[0]?.url)).toBe("/api/diagnostics");
    expect(calls[0]?.init.method).toBe("GET");
    expect(headerValue(calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );
    const record = result as {
      blob?: Blob;
      data?: Blob;
      filename?: string;
      name?: string;
    };
    expect(record.blob ?? record.data).toBe(expected);
    expect(record.filename ?? record.name).toBe("braid-diagnostics.txt");
  });

  it("http_client_keeps_list_tokens_and_revoke_token", async () => {
    const list = captureHttp({ tokens: [{ token_id: "d1" }] });
    await expect(list.client.listTokens()).resolves.toEqual([
      { token_id: "d1" },
    ]);
    expect(pathOf(list.calls[0]?.url)).toBe("/api/auth/tokens");

    const revoke = captureHttpStatus(204, undefined);
    await revoke.client.revokeToken("d1");
    expect(pathOf(revoke.calls[0]?.url)).toBe("/api/auth/tokens/d1");
    expect(revoke.calls[0]?.init.method).toBe("DELETE");
  });

  function connectedClient(
    helloResult: unknown,
    sockets: FakeWebSocket[],
  ): RpcClient {
    const makeSocket = (url: string, protocols: string[]): RpcSocket => {
      const socket = new FakeWebSocket(url, protocols);
      socket.reply = (frame) =>
        socket.deliver({
          jsonrpc: "2.0",
          id: frame.id,
          result: helloResult,
        });
      sockets.push(socket);
      queueMicrotask(() => socket.open());
      return socket;
    };
    return new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
  }

  function commandFrame(socket: FakeWebSocket, method: string): SentFrame {
    const frame = socket.sent.find((item) => item.method === method);
    if (!frame) throw new Error(`${method} was not sent`);
    return frame;
  }

  it("rpc_client_global_subscribe_coexists_with_thread_subscribe", async () => {
    const sockets: FakeWebSocket[] = [];
    const snapshot = {
      pending_approvals: [],
      pending_action_approvals: [],
      auth_required_threads: [],
    };
    const client = connectedClient(
      { host: hostDescriptor("hostA"), session_id: "s1" },
      sockets,
    );
    await expect(client.connect()).resolves.toMatchObject({ host_id: "hostA" });

    const global = client.globalSubscribe();
    const thread = client.subscribeThread("t1", 0);
    await flush();
    const socket = sockets[0];
    if (!socket) throw new Error("socket missing");
    const globalFrame = commandFrame(socket, "global_subscribe");
    const threadFrame = commandFrame(socket, "thread_subscribe");
    expect(threadFrame.params).toMatchObject({ thread_id: "t1", last_seq: 0 });
    socket.deliver({
      jsonrpc: "2.0",
      id: threadFrame.id,
      result: { ok: true },
    });
    socket.deliver({ jsonrpc: "2.0", id: globalFrame.id, result: snapshot });
    await expect(global).resolves.toEqual(snapshot);
    await expect(thread).resolves.toMatchObject({ ok: true });
  });

  it("rpc_client_ping_and_rename_thread_send_expected_methods", async () => {
    const sockets: FakeWebSocket[] = [];
    const client = connectedClient(
      { host: hostDescriptor("hostA"), session_id: "s1" },
      sockets,
    );
    await expect(client.connect()).resolves.toMatchObject({ host_id: "hostA" });

    const ping = client.ping();
    const rename = client.renameThread("t1", "New title");
    await flush();
    const socket = sockets[0];
    if (!socket) throw new Error("socket missing");
    const pingFrame = commandFrame(socket, "session_ping");
    const renameFrame = commandFrame(socket, "thread_rename");
    expect(renameFrame.params).toMatchObject({
      thread_id: "t1",
      title: "New title",
    });
    socket.deliver({
      jsonrpc: "2.0",
      id: renameFrame.id,
      result: { ok: true },
    });
    socket.deliver({
      jsonrpc: "2.0",
      id: pingFrame.id,
      result: { server_time: 1_760_000_000_000 },
    });
    const pong = await ping;
    expect(
      Number((pong as { server_time?: unknown }).server_time),
    ).toBeGreaterThan(0);
    await expect(rename).resolves.toMatchObject({ ok: true });
  });

  // U3: the dismiss command sends the exact method and params.
  it("rpc_client_dismiss_merge_conflict_sends_expected_params", async () => {
    const sockets: FakeWebSocket[] = [];
    const client = connectedClient(
      { host: hostDescriptor("hostA"), session_id: "s1" },
      sockets,
    );
    await expect(client.connect()).resolves.toMatchObject({ host_id: "hostA" });

    const call = client.dismissMergeConflict("p1", "ws1");
    await flush();
    const socket = sockets[0];
    if (!socket) throw new Error("socket missing");
    const frame = commandFrame(socket, "workspace_dismiss_merge_conflict");
    expect(frame.params).toEqual({ project_id: "p1", workspace_id: "ws1" });

    const workspace = { ...workspaceFixture("ws1"), merge_conflict: null };
    socket.deliver({ jsonrpc: "2.0", id: frame.id, result: workspace });
    await expect(call).resolves.toEqual(workspace);
  });

  // REQ-006/AC-013: both legacy shorthand and a full decision reach the wire unchanged.
  it("rpc_client_respond_approval_wires_exact_decision_payload", async () => {
    type WireDecision = {
      outcome: "approved" | "denied" | "answered" | "cancelled" | "unknown";
      modified_input: unknown;
      answer: string | null;
    };
    type RespondApprovalClient = {
      respondApproval(
        threadId: string,
        approvalId: string,
        decision: "approve" | "reject" | WireDecision,
      ): Promise<unknown>;
    };

    const legacySockets: FakeWebSocket[] = [];
    const legacy = connectedClient(
      { host: hostDescriptor("hostA"), session_id: "s1" },
      legacySockets,
    );
    await expect(legacy.connect()).resolves.toMatchObject({ host_id: "hostA" });
    const legacyCall = legacy.respondApproval("t1", "ap-1", "approve");
    const legacySocket = legacySockets[0];
    if (!legacySocket) throw new Error("socket missing");
    const legacyFrame = commandFrame(legacySocket, "approval_respond");
    expect(legacyFrame.params).toEqual({
      thread_id: "t1",
      approval_id: "ap-1",
      decision: { outcome: "approved", modified_input: null, answer: null },
    });
    legacySocket.deliver({
      jsonrpc: "2.0",
      id: legacyFrame.id,
      result: { ok: true },
    });
    await expect(legacyCall).resolves.toMatchObject({ ok: true });

    const answeredDecision: WireDecision = {
      outcome: "answered",
      modified_input: null,
      answer: "staging",
    };
    const answeredSockets: FakeWebSocket[] = [];
    const answered = connectedClient(
      { host: hostDescriptor("hostA"), session_id: "s2" },
      answeredSockets,
    );
    await expect(answered.connect()).resolves.toMatchObject({
      host_id: "hostA",
    });
    const wire = answered as unknown as RespondApprovalClient;
    const answeredCall = wire.respondApproval("t2", "ap-2", answeredDecision);
    const answeredSocket = answeredSockets[0];
    if (!answeredSocket) throw new Error("socket missing");
    const answeredFrame = commandFrame(answeredSocket, "approval_respond");
    expect(answeredFrame.params).toEqual({
      thread_id: "t2",
      approval_id: "ap-2",
      decision: {
        outcome: "answered",
        modified_input: null,
        answer: "staging",
      },
    });
    answeredSocket.deliver({
      jsonrpc: "2.0",
      id: answeredFrame.id,
      result: { ok: true },
    });
    await expect(answeredCall).resolves.toMatchObject({ ok: true });
  });

  it("rpc_client_version_skew_marks_incompatible_and_stops_reconnecting", async () => {
    vi.useFakeTimers();
    try {
      const skewHosts = [
        { label: "newer minimum", host: hostDescriptor("host-new", 6) },
        {
          label: "older protocol",
          host: { ...hostDescriptor("host-old"), protocol_version: 2 },
        },
      ];
      for (const { label, host } of skewHosts) {
        const statuses: string[] = [];
        let socketCount = 0;
        const makeSocket = (url: string, protocols: string[]): RpcSocket => {
          socketCount += 1;
          const socket = new FakeWebSocket(url, protocols);
          socket.reply = (frame) =>
            socket.deliver({
              jsonrpc: "2.0",
              id: frame.id,
              result: { host, session_id: "skew" },
            });
          queueMicrotask(() => socket.open());
          return socket;
        };
        const client = new RpcClient({
          hostId: host.host_id,
          url: "ws://localhost/ws/rpc",
          makeSocket,
          baseReconnectDelayMs: 10,
          maxReconnectDelayMs: 10,
          onStatus: (status: string) => statuses.push(status),
        } as RpcClientOptions & { onStatus?: (status: string) => void });
        const register = (
          client as unknown as {
            onStatus?: (listener: (status: string) => void) => void;
          }
        ).onStatus;
        if (typeof register === "function") {
          register.call(client, (status: string) => statuses.push(status));
        }

        const connection = client.connect();
        await flush();
        await expect(connection, label).rejects.toThrow(/protocol/i);
        expect(rpcStatus(client), label).toBe("incompatible");
        expect(statuses, label).toContain("incompatible");
        expect(socketCount, label).toBe(1);
        await vi.advanceTimersByTimeAsync(60_000);
        expect(socketCount, label).toBe(1);
      }

      // A compatible host still reports connected and reconnects after a close.
      const sockets: FakeWebSocket[] = [];
      let count = 0;
      const makeSocket = (url: string, protocols: string[]): RpcSocket => {
        count += 1;
        const socket = new FakeWebSocket(url, protocols);
        socket.reply = (frame) =>
          socket.deliver({
            jsonrpc: "2.0",
            id: frame.id,
            result: {
              host: hostDescriptor("host-ok"),
              session_id: `s${count}`,
            },
          });
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      };
      const compatible = new RpcClient({
        hostId: "host-ok",
        url: "ws://localhost/ws/rpc",
        makeSocket,
        baseReconnectDelayMs: 10,
        maxReconnectDelayMs: 10,
      });
      await expect(compatible.connect()).resolves.toMatchObject({
        host_id: "host-ok",
      });
      expect(rpcStatus(compatible)).toBe("connected");
      sockets[0]?.onclose?.();
      await vi.advanceTimersByTimeAsync(200);
      expect(count).toBe(2);
      expect(rpcStatus(compatible)).toBe("connected");
    } finally {
      vi.useRealTimers();
    }
  });
});

// --- per-host federation projections and query keys -----------------------

import type { PullRequestRecord } from "@braid/protocol-ts";

type ProjectionHost = Record<string, unknown>;

function projectionHost(store: BraidStoreApi, hostId: string): ProjectionHost {
  const hosts = store.getState().hosts as Record<string, ProjectionHost>;
  return hosts[hostId] ?? {};
}

function projectionSlice(
  store: BraidStoreApi,
  hostId: string,
  name: string,
): Record<string, unknown> {
  const value = projectionHost(store, hostId)[name];
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`${name} slice is missing on ${hostId}`);
  }
  return value as Record<string, unknown>;
}

function pullRequestRecord(number: number): PullRequestRecord {
  return {
    number,
    title: `PR ${number}`,
    state: "open",
    head_branch: `feat/${number}`,
    base_branch: "main",
    stack_order: number,
    url: `https://example.test/pull/${number}`,
  };
}

function federationKey(name: string, args: unknown[]): unknown[] {
  const group = (clientQueries as unknown as Record<string, unknown>)[name];
  const record = group as Record<string, unknown> | undefined;
  const factory = record?.list ?? record?.all;
  if (typeof factory !== "function") {
    throw new Error(`${name} key factory is missing`);
  }
  const value = (factory as (...values: unknown[]) => unknown)(...args);
  const key = Array.isArray(value)
    ? value
    : (value as { queryKey?: unknown } | undefined)?.queryKey;
  if (!Array.isArray(key)) {
    throw new Error(`${name} query key is missing`);
  }
  return key;
}

describe("client runtime federation projections", () => {
  it("global_events_update_host_a_slices_without_touching_host_b", () => {
    const store = createBraidStore();
    store.applyEvent(
      "hostA",
      envelope(0, "t1", { type: "thread_created", thread: thread("t1") }),
    );
    store.applyEvent(
      "hostB",
      envelope(0, "t1", {
        type: "thread_created",
        thread: thread("t1", "pB"),
      }),
    );

    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "thread_renamed",
        thread: { ...thread("t1"), title: "Renamed title", updated_at: 2 },
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "pull_requests_updated",
        thread_id: "t1",
        pull_requests: [pullRequestRecord(7)],
      }),
    );
    const handoff: Activity = {
      activity_id: "handoff-1",
      thread_id: "t1",
      turn_id: "turn-1",
      kind: "handoff",
      summary: "Switched to OpenCode",
      payload: { from: "codex", to: "opencode" },
      created_at: 2,
    };
    store.applyEvent(
      "hostA",
      envelope(3, "t1", { type: "activity", activity: handoff }),
    );

    const a = projectionHost(store, "hostA");
    const renamed = ((a.threads as Thread[] | undefined) ?? []).find(
      (item) => item.thread_id === "t1",
    );
    expect(renamed?.title).toBe("Renamed title");
    const pullRequests = projectionSlice(store, "hostA", "pullRequestsByThread")
      .t1 as PullRequestRecord[] | undefined;
    expect(pullRequests ?? []).toContainEqual(pullRequestRecord(7));
    const activities = projectionSlice(store, "hostA", "activitiesByThread")
      .t1 as Activity[] | undefined;
    expect(activities ?? []).toContainEqual(handoff);

    const b = projectionHost(store, "hostB");
    expect(
      ((b.threads as Thread[] | undefined) ?? []).find(
        (item) => item.thread_id === "t1",
      )?.title,
    ).toBe("t1");
    expect(b.pullRequestsByThread ?? {}).toEqual({});
    expect(b.activitiesByThread ?? {}).toEqual({});
  });

  it("federation_query_keys_are_host_scoped_distinct_and_stable", () => {
    const cases: Array<{ name: string; args: unknown[]; idIndex: number }> = [
      { name: "hostKeys", args: ["hostA"], idIndex: -1 },
      { name: "fsKeys", args: ["hostA", "/repo"], idIndex: 1 },
      { name: "pullRequestKeys", args: ["hostA", "t1"], idIndex: 1 },
      { name: "authTokenKeys", args: ["hostA"], idIndex: -1 },
    ];
    const domains = new Set<string>();
    for (const { name, args, idIndex } of cases) {
      const key = federationKey(name, args);
      expect(key[0], name).toBe("hostA");
      expect(typeof key[1] === "string" && key[1].length > 0, name).toBe(true);
      expect(federationKey(name, args), name).toEqual(key);
      expect(
        federationKey(name, ["hostB", ...args.slice(1)]),
        name,
      ).not.toEqual(key);
      if (idIndex > 0) {
        const changed = [...args];
        changed[idIndex] = `${String(args[idIndex])}-2`;
        expect(federationKey(name, changed), name).not.toEqual(key);
      }
      domains.add(String(key[1]));
    }
    expect(domains.size).toBe(cases.length);
  });
});

describe("pull request sync acknowledgment", () => {
  it("sync_thread_pull_requests_resolves_void_for_202_accepted", async () => {
    const calls: FetchCall[] = [];
    // The host acknowledges the outbox effect without a PR stack body. Reading
    // `pull_requests` from this acknowledgment is the regression being probed.
    const ack = {
      accepted: true,
      get pull_requests(): never {
        throw new Error(
          "sync acknowledgment must not be read as a pull_requests body",
        );
      },
    };
    const client = new HttpClient({
      baseUrl: "https://host.example",
      token: "device-token",
      fetchImpl: (async (url: string, init?: RequestInit) => {
        calls.push({ url, init: (init ?? {}) as Record<string, unknown> });
        return {
          ok: true,
          status: 202,
          headers: { get: () => null },
          json: async () => ack,
        } as unknown as Response;
      }) as typeof fetch,
    });

    await expect(client.syncThreadPullRequests("t1")).resolves.toBeUndefined();
    expect(pathOf(calls[0]?.url)).toBe("/api/threads/t1/pull-requests/sync");
    expect(calls[0]?.init.method).toBe("POST");
  });
});

// REQ-014/AC-014: favorites are validated, deduplicated, capped and replaced as one list.
describe("favorite model preferences", () => {
  type FavoritePair = { providerId: string; modelId: string };
  const preferencesKey = "braid.preferences";

  function favoritePair(providerId: string, modelId: string): FavoritePair {
    return { providerId, modelId };
  }

  function favoritesOf(store: BraidStoreApi): unknown {
    const state = store.getState() as {
      preferences?: { favoriteModels?: unknown };
    };
    return state.preferences?.favoriteModels;
  }

  function rawFavorites(): unknown {
    const raw = window.localStorage.getItem(preferencesKey);
    if (!raw) {
      return undefined;
    }
    return (JSON.parse(raw) as { favoriteModels?: unknown }).favoriteModels;
  }

  it("favorite_models_persist_restore_and_never_store_token_like_values", () => {
    const tokenLike = "a".repeat(64);
    window.localStorage.setItem(
      preferencesKey,
      JSON.stringify({ token: tokenLike }),
    );
    const first = favoritePair("codex", "gpt-5");
    const second = favoritePair("claude", "sonnet-4");
    const store = createBraidStore();

    store.setPreferences({ favoriteModels: [first, second] });

    const raw = window.localStorage.getItem(preferencesKey) ?? "";
    expect(JSON.parse(raw)).toMatchObject({ favoriteModels: [first, second] });
    expect(raw).not.toContain(tokenLike);
    expect(raw).not.toMatch(/[A-Za-z0-9_-]{64,}/);
    expect(favoritesOf(store)).toEqual([first, second]);
    expect(favoritesOf(createBraidStore())).toEqual([first, second]);
  });

  it("favorite_models_filter_invalid_entries_on_read_and_write", () => {
    const valid = favoritePair("codex", "gpt-5");
    window.localStorage.setItem(
      preferencesKey,
      JSON.stringify({
        favoriteModels: [
          "not-an-object",
          { providerId: 7, modelId: "numeric-provider" },
          { providerId: "claude", modelId: "" },
          { providerId: "claude" },
          valid,
        ],
      }),
    );
    const store = createBraidStore();

    expect(favoritesOf(store)).toEqual([valid]);

    store.setPreferences({
      favoriteModels: favoritesOf(store) as FavoritePair[],
    });
    expect(rawFavorites()).toEqual([valid]);
  });

  it("favorite_models_collapse_duplicates_and_cap_at_one_hundred", () => {
    const repeated = favoritePair("codex", "repeated");
    const distinct = Array.from({ length: 115 }, (_, index) =>
      favoritePair(`provider-${index}`, `model-${index}`),
    );
    const expected = [repeated, ...distinct].slice(0, 100);
    const store = createBraidStore();

    store.setPreferences({
      favoriteModels: [
        repeated,
        repeated,
        repeated,
        repeated,
        repeated,
        ...distinct,
      ],
    });

    const rawList = rawFavorites();
    expect(Array.isArray(rawList)).toBe(true);
    const list = (rawList ?? []) as FavoritePair[];
    expect(list.length).toBeLessThanOrEqual(100);
    expect(list).toEqual(expected);
    const composites = list.map(
      (item) => `${item.providerId}\u0000${item.modelId}`,
    );
    expect(new Set(composites).size).toBe(list.length);
    expect(favoritesOf(store)).toEqual(expected);
  });

  it("favorite_models_explicit_patch_replaces_the_whole_list", () => {
    const a = favoritePair("codex", "gpt-5");
    const b = favoritePair("claude", "sonnet-4");
    const c = favoritePair("opencode", "zen");
    const store = createBraidStore();

    store.setPreferences({ favoriteModels: [a, b] });
    expect(favoritesOf(store)).toEqual([a, b]);
    expect(rawFavorites()).toEqual([a, b]);

    store.setPreferences({ favoriteModels: [c] });
    expect(favoritesOf(store)).toEqual([c]);
    expect(rawFavorites()).toEqual([c]);
    expect(favoritesOf(createBraidStore())).toEqual([c]);
  });
});

// --- hidden No Project registration ----------------------------------------

/** Structural view of the REST methods a hidden No Project context needs. */
type NoProjectHttp = {
  getNoProject?: () => Promise<Project | null>;
  ensureNoProject?: () => Promise<Project>;
};

function noProjectHttp(client: HttpClient): NoProjectHttp {
  return client as unknown as NoProjectHttp;
}

describe("no project registration", () => {
  // The hidden project is read with a GET whose 404 means "not registered".
  it("http_client_get_no_project_maps_200_to_project_and_404_to_null", async () => {
    const hidden = project("no-project");
    const found = captureHttp(hidden);
    const reader = noProjectHttp(found.client);
    expect(typeof reader.getNoProject, "HttpClient.getNoProject").toBe(
      "function",
    );
    await expect(reader.getNoProject?.()).resolves.toEqual(hidden);
    expect(pathOf(found.calls[0]?.url)).toBe("/api/no-project");
    expect(found.calls[0]?.init.method).toBe("GET");

    const missing = captureHttpStatus(404, {
      code: "not_found",
      message: "not found",
      detail: null,
    });
    await expect(
      noProjectHttp(missing.client).getNoProject?.(),
    ).resolves.toBeNull();
  });

  // A host may wrap the read in a `{ project }` envelope, with `null` when absent.
  it("http_client_get_no_project_accepts_the_project_envelope", async () => {
    const absent = captureHttp({ project: null });
    await expect(
      noProjectHttp(absent.client).getNoProject?.(),
    ).resolves.toBeNull();
    expect(pathOf(absent.calls[0]?.url)).toBe("/api/no-project");
    expect(absent.calls[0]?.init.method).toBe("GET");

    const hidden = project("no-project");
    const found = captureHttp({ project: hidden });
    await expect(noProjectHttp(found.client).getNoProject?.()).resolves.toEqual(
      hidden,
    );
    expect(pathOf(found.calls[0]?.url)).toBe("/api/no-project");

    const failed = captureHttpStatus(500, {
      code: "internal",
      message: "host failed",
      detail: null,
    });
    await expect(
      noProjectHttp(failed.client).getNoProject?.(),
    ).rejects.toBeInstanceOf(Error);
  });

  // Creation is a POST; a duplicate registration carries the server message.
  it("http_client_ensure_no_project_posts_and_carries_conflict_message", async () => {
    const hidden = project("no-project");
    const created = captureHttp(hidden);
    const creator = noProjectHttp(created.client);
    expect(typeof creator.ensureNoProject, "HttpClient.ensureNoProject").toBe(
      "function",
    );
    await expect(creator.ensureNoProject?.()).resolves.toEqual(hidden);
    expect(pathOf(created.calls[0]?.url)).toBe("/api/no-project");
    expect(created.calls[0]?.init.method).toBe("POST");

    const conflict = captureHttpStatus(409, {
      code: "invalid_state",
      message: "No Project already exists",
      detail: null,
    });
    const error = await noProjectHttp(conflict.client)
      .ensureNoProject?.()
      .catch((cause: unknown) => cause);
    expect(error).toBeInstanceOf(Error);
    expect(String((error as { message?: unknown })?.message)).toContain(
      "No Project already exists",
    );
  });

  // The descriptor must run its query through the same getNoProject REST read.
  it("project_keys_no_project_reads_through_get_no_project", async () => {
    const hidden = project("no-project");
    const { client, calls } = captureHttp(hidden);
    const group = projectKeys as unknown as Record<string, unknown>;
    const factory = group.noProject;
    expect(typeof factory, "projectKeys.noProject").toBe("function");
    const definition = (
      factory as (
        hostId: string,
        http: HttpClient,
      ) => { queryKey: unknown[]; queryFn: () => Promise<Project | null> }
    )("hostA", client);
    expect(definition.queryKey[0]).toBe("hostA");
    await expect(definition.queryFn()).resolves.toEqual(hidden);
    expect(pathOf(calls[0]?.url)).toBe("/api/no-project");
  });

  it("lists archived threads from the archive endpoint and exposes an archived query descriptor", async () => {
    const threads = [
      thread("t-archived-1", "p1"),
      thread("t-archived-2", "p2"),
    ];
    const archive = captureHttp({ threads });
    type ArchivedReader = {
      listArchivedThreads?: () => Promise<Thread[]>;
    };
    const reader = archive.client as unknown as ArchivedReader;
    expect(
      typeof reader.listArchivedThreads,
      "HttpClient.listArchivedThreads",
    ).toBe("function");
    await expect(reader.listArchivedThreads?.()).resolves.toEqual(threads);
    expect(pathOf(archive.calls[0]?.url)).toBe("/api/archived-threads");
    expect(archive.calls[0]?.init.method).toBe("GET");

    const group = clientQueries.threadKeys as unknown as Record<
      string,
      unknown
    >;
    const factory = group.archived;
    expect(typeof factory, "threadKeys.archived").toBe("function");
    const definition = (
      factory as (
        hostId: string,
        http: HttpClient,
      ) => { queryKey: unknown[]; queryFn: () => Promise<Thread[]> }
    )("hostA", archive.client);
    expect(definition.queryKey).toEqual(["hostA", "thread", "archived"]);
    await expect(definition.queryFn()).resolves.toEqual(threads);
    expect(pathOf(archive.calls[1]?.url)).toBe("/api/archived-threads");
  });
});

describe("archived session cleanup http bindings", () => {
  it("http_client_archived_session_cleanup_uses_rules_and_cleanup_routes", async () => {
    const rules = { enabled: true, retention_days: 30, updated_at: 100 };
    const read = captureHttp(rules);
    await expect(read.client.getArchivedSessionCleanupRules()).resolves.toEqual(
      rules,
    );
    expect(pathOf(read.calls[0]?.url)).toBe(
      "/api/archived-session-cleanup-rules",
    );
    expect(read.calls[0]?.init.method).toBe("GET");

    const updateBody = { enabled: false, retention_days: 45 };
    const updated = { ...updateBody, updated_at: 200 };
    const update = captureHttp(updated);
    await expect(
      update.client.updateArchivedSessionCleanupRules(updateBody),
    ).resolves.toEqual(updated);
    expect(pathOf(update.calls[0]?.url)).toBe(
      "/api/archived-session-cleanup-rules",
    );
    expect(update.calls[0]?.init.method).toBe("PATCH");
    expect(JSON.parse(String(update.calls[0]?.init.body))).toEqual(updateBody);

    const response = {
      items: [],
      deleted_threads: 0,
      failed_threads: 0,
    };
    const expired = captureHttp(response);
    await expect(
      expired.client.cleanupExpiredArchivedSessions(),
    ).resolves.toEqual(response);
    expect(pathOf(expired.calls[0]?.url)).toBe(
      "/api/archived-sessions/cleanup-expired",
    );
    expect(expired.calls[0]?.init.method).toBe("POST");
    expect(expired.calls[0]?.init.body).toBeUndefined();

    const single = captureHttp(response);
    await expect(
      single.client.cleanupArchivedSession("thread/one two"),
    ).resolves.toEqual(response);
    expect(pathOf(single.calls[0]?.url)).toBe(
      "/api/archived-sessions/thread%2Fone%20two/cleanup",
    );
    expect(single.calls[0]?.init.method).toBe("POST");
  });
});

// --- Step 5 additive reads, query keys and compatibility -------------------

type AdditiveHttp = {
  searchThreads?: (
    query: string,
    projectIds?: string[],
    limit?: number,
  ) => Promise<ThreadSearchResponse>;
  getUsage?: (days?: number) => Promise<UsageSummary>;
  getProviderQuotas?: () => Promise<ProviderQuotasResponse>;
  refreshProviderQuotas?: (
    providerId?: string,
  ) => Promise<ProviderQuotasResponse>;
  getProjectPullRequests?: (projectId: string) => Promise<ProjectPullRequests>;
  getProjectIssues?: (projectId: string) => Promise<ProjectIssues>;
};

function additiveHttp(client: HttpClient): AdditiveHttp {
  return client as unknown as AdditiveHttp;
}

function searchResult(
  threadId: string,
  projectId: string,
  matchKind: "title" | "message",
): ThreadSearchResponse["results"][number] {
  return {
    thread_id: threadId,
    project_id: projectId,
    title: "quasar ledger",
    match_kind: matchKind,
    archived_at: null,
    updated_at: 9,
  };
}

function usageFixture(): UsageSummary {
  const totals = {
    input_tokens: 10,
    output_tokens: 5,
    total_tokens: 15,
    cost_usd: 0.25,
  };
  const cost = { reported_usd: 0.25, reported_turns: 1, missing_turns: 0 };
  const bucket = { key: "2026-12-16", usage: totals, cost };
  return {
    days: 30,
    totals,
    providers: [{ key: "codex", usage: totals, cost }],
    models: [{ key: "codex/gpt-5", usage: totals, cost }],
    projects: [{ key: "p1", usage: totals, cost }],
    cost,
    daily: [bucket],
    weekly: [{ key: "2026-12-14", usage: totals, cost }],
  };
}

function providerQuotasFixture(): ProviderQuotasResponse {
  return {
    generated_at: 1000,
    manual_cooldown_secs: 60,
    auto_refresh_secs: 300,
    cache_ttl_secs: 60,
    snapshots: [
      {
        provider_id: "claude",
        display_name: "Claude Code",
        status: "ready",
        plan: "pro",
        source: 'claude -p "/usage" --output-format json --setting-sources ""',
        groups: [
          {
            id: "claude",
            name: "Claude Code",
            windows: [
              {
                id: "session",
                window_minutes: 300,
                remaining_percent: 75,
                used_percent: 25,
                resets_at: 1_900_000_000,
                reset_text: "Resets 5pm",
                label: null,
              },
            ],
          },
        ],
        message: null,
        hint: null,
        raw_output: null,
        duration_ms: 5,
        exit_code: 0,
        updated_at: 1000,
        last_attempt_at: 1000,
        refresh_allowed_at: 61_000,
        next_refresh_at: 301_000,
        stale: false,
        consecutive_failures: 0,
      },
    ],
  };
}

function projectPullRequestsFixture(projectId: string): ProjectPullRequests {
  return {
    project_id: projectId,
    pull_requests: [
      {
        number: 7,
        title: "Ledger fix",
        state: "open",
        head_branch: "feat/ledger",
        base_branch: "main",
        url: "https://example.test/pull/7",
      },
    ],
    unavailable: false,
  };
}

function projectIssuesFixture(projectId: string): ProjectIssues {
  return {
    project_id: projectId,
    issues: [
      {
        number: 12,
        title: "Ledger issue",
        labels: ["bug"],
        url: "https://example.test/issues/12",
      },
    ],
    unavailable: true,
  };
}

type QueryDefinition = {
  queryKey: unknown[];
  queryFn: () => Promise<unknown>;
};

function descriptorOf(
  groupName: string,
  method: string,
  args: unknown[],
): QueryDefinition {
  const groups = clientQueries as unknown as Record<string, unknown>;
  const group = groups[groupName] as Record<string, unknown> | undefined;
  const factory = group?.[method];
  if (typeof factory !== "function") {
    throw new Error(`${groupName}.${method} query factory is missing`);
  }
  const value = (factory as (...values: unknown[]) => unknown)(...args);
  const definition = value as {
    queryKey?: unknown;
    queryFn?: unknown;
  };
  if (
    !Array.isArray(definition.queryKey) ||
    typeof definition.queryFn !== "function"
  ) {
    throw new Error(`${groupName}.${method} query descriptor is missing`);
  }
  return {
    queryKey: definition.queryKey,
    queryFn: definition.queryFn as () => Promise<unknown>,
  };
}

describe("additive client-runtime reads", () => {
  // REQ-003/AC-004: search sends only supplied filters and encodes project ids.
  it("http_client_search_threads_encodes_query_and_optional_filters", async () => {
    const results = [searchResult("t1", "p1", "message")];
    const full = captureHttp({ results });
    const reader = additiveHttp(full.client);
    expect(typeof reader.searchThreads, "HttpClient.searchThreads").toBe(
      "function",
    );
    await expect(
      reader.searchThreads!("  quasar ledger  ", ["p 1/x", "p2"], 20),
    ).resolves.toEqual({ results });
    const url = new URL(String(full.calls[0]?.url));
    expect(url.pathname).toBe("/api/threads/search");
    expect(full.calls[0]?.init.method).toBe("GET");
    expect(url.searchParams.get("q")).toBe("quasar ledger");
    expect(url.searchParams.get("project_ids")).toBe("p 1/x,p2");
    expect(url.searchParams.get("limit")).toBe("20");

    const minimal = captureHttp({ results });
    await additiveHttp(minimal.client).searchThreads!(" q ");
    const minimalUrl = new URL(String(minimal.calls[0]?.url));
    expect(minimalUrl.pathname).toBe("/api/threads/search");
    expect(Array.from(minimalUrl.searchParams.keys())).toEqual(["q"]);
    expect(minimalUrl.searchParams.get("q")).toBe("q");
  });

  // REQ-010/AC-013: usage is one host-scoped read with an optional period.
  it("http_client_get_usage_reads_the_usage_route", async () => {
    const summary = usageFixture();
    const period = captureHttp(summary);
    const reader = additiveHttp(period.client);
    expect(typeof reader.getUsage, "HttpClient.getUsage").toBe("function");
    await expect(reader.getUsage!(30)).resolves.toEqual(summary);
    const url = new URL(String(period.calls[0]?.url));
    expect(url.pathname).toBe("/api/usage");
    expect(url.searchParams.get("days")).toBe("30");
    expect(headerValue(period.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const all = captureHttp(summary);
    await additiveHttp(all.client).getUsage!();
    const allUrl = new URL(String(all.calls[0]?.url));
    expect(allUrl.pathname).toBe("/api/usage");
    expect(Array.from(allUrl.searchParams.keys())).toEqual([]);
  });

  it("http_client_reads_and_refreshes_provider_quotas", async () => {
    const quotas = providerQuotasFixture();
    const read = captureHttp(quotas);
    const reader = additiveHttp(read.client);
    expect(
      typeof reader.getProviderQuotas,
      "HttpClient.getProviderQuotas",
    ).toBe("function");
    expect(
      typeof reader.refreshProviderQuotas,
      "HttpClient.refreshProviderQuotas",
    ).toBe("function");
    await expect(reader.getProviderQuotas!()).resolves.toEqual(quotas);
    expect(read.calls[0]?.url).toBe("https://host.example/api/provider-quotas");
    expect(read.calls[0]?.init.method).toBe("GET");
    expect(headerValue(read.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const all = captureHttp(quotas);
    await expect(
      additiveHttp(all.client).refreshProviderQuotas!(),
    ).resolves.toEqual(quotas);
    expect(all.calls[0]?.url).toBe(
      "https://host.example/api/provider-quotas/refresh",
    );
    expect(all.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(all.calls[0]?.init.body))).toEqual({});
    expect(headerValue(all.calls[0]?.init, "content-type")).toBe(
      "application/json",
    );
    expect(headerValue(all.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const one = captureHttp(quotas);
    await expect(
      additiveHttp(one.client).refreshProviderQuotas!("claude"),
    ).resolves.toEqual(quotas);
    expect(one.calls[0]?.url).toBe(
      "https://host.example/api/provider-quotas/refresh",
    );
    expect(one.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(one.calls[0]?.init.body))).toEqual({
      provider_id: "claude",
    });
  });

  // REQ-011/REQ-012/AC-014: per-project forge reads carry the wire status.
  it("http_client_reads_per_project_pull_requests_and_issues", async () => {
    const projectId = "p 1/x";
    const pullRequests = projectPullRequestsFixture(projectId);
    const pr = captureHttp(pullRequests);
    const prReader = additiveHttp(pr.client);
    expect(
      typeof prReader.getProjectPullRequests,
      "HttpClient.getProjectPullRequests",
    ).toBe("function");
    await expect(prReader.getProjectPullRequests!(projectId)).resolves.toEqual(
      pullRequests,
    );
    expect(pr.calls[0]?.url).toBe(
      "https://host.example/api/projects/p%201%2Fx/pull-requests",
    );
    expect(pr.calls[0]?.init.method).toBe("GET");

    const issues = projectIssuesFixture(projectId);
    const issue = captureHttp(issues);
    const issueReader = additiveHttp(issue.client);
    expect(
      typeof issueReader.getProjectIssues,
      "HttpClient.getProjectIssues",
    ).toBe("function");
    await expect(issueReader.getProjectIssues!(projectId)).resolves.toEqual(
      issues,
    );
    expect(issue.calls[0]?.url).toBe(
      "https://host.example/api/projects/p%201%2Fx/issues",
    );
    expect(issue.calls[0]?.init.method).toBe("GET");
    expect(issues.unavailable).toBe(true);
  });

  // REQ-016/AC-019: an older host's 404 is an error, never fabricated data.
  it("http_client_additive_reads_reject_a_404_instead_of_fabricating_data", async () => {
    const notFound = () =>
      captureHttpStatus(404, {
        code: "not_found",
        message: "route missing",
        detail: null,
      });
    const cases: Array<{
      label: string;
      call: (client: HttpClient) => Promise<unknown>;
    }> = [
      {
        label: "search",
        call: (client) => additiveHttp(client).searchThreads!("q")!,
      },
      {
        label: "usage",
        call: (client) => additiveHttp(client).getUsage!(7)!,
      },
      {
        label: "project pull requests",
        call: (client) => additiveHttp(client).getProjectPullRequests!("p1")!,
      },
      {
        label: "project issues",
        call: (client) => additiveHttp(client).getProjectIssues!("p1")!,
      },
    ];
    for (const { label, call } of cases) {
      const missing = notFound();
      await expect(call(missing.client), label).rejects.toMatchObject({
        status: 404,
      });
      expect(missing.calls, label).toHaveLength(1);
    }
  });

  // Stable keys: [hostId, domain, ...], with query/project identity included.
  it("additive_query_keys_are_stable_scoped_and_collision_free", async () => {
    const searchBody = { results: [searchResult("t1", "p1", "title")] };
    const search = captureHttp(searchBody);
    const searchArgs = [
      "hostA",
      "quasar ledger",
      ["p1", "p2"],
      20,
      search.client,
    ];
    const searchKey = descriptorOf("threadKeys", "search", searchArgs).queryKey;
    expect(searchKey).toEqual([
      "hostA",
      "thread",
      "search",
      "quasar ledger",
      ["p1", "p2"],
      20,
    ]);
    expect(descriptorOf("threadKeys", "search", searchArgs).queryKey).toEqual(
      searchKey,
    );
    expect(
      descriptorOf("threadKeys", "search", ["hostB", ...searchArgs.slice(1)])
        .queryKey,
    ).not.toEqual(searchKey);
    expect(
      descriptorOf("threadKeys", "search", [
        "hostA",
        "other",
        ...searchArgs.slice(3),
      ]).queryKey,
    ).not.toEqual(searchKey);
    expect(
      descriptorOf("threadKeys", "search", [
        "hostA",
        "quasar ledger",
        ["p3"],
        20,
        search.client,
      ]).queryKey,
    ).not.toEqual(searchKey);
    expect(
      descriptorOf("threadKeys", "search", [
        "hostA",
        "quasar ledger",
        ["p1", "p2"],
        10,
        search.client,
      ]).queryKey,
    ).not.toEqual(searchKey);
    const searchDescriptor = descriptorOf("threadKeys", "search", searchArgs);
    await expect(searchDescriptor.queryFn()).resolves.toEqual(searchBody);
    expect(pathOf(search.calls[0]?.url)).toBe("/api/threads/search");

    const usageSummary = usageFixture();
    const usage = captureHttp(usageSummary);
    const usageKey = descriptorOf("usageKeys", "list", [
      "hostA",
      7,
      usage.client,
    ]).queryKey;
    expect(usageKey).toEqual(["hostA", "usage", "list", 7]);
    expect(descriptorOf("usageKeys", "all", ["hostA"]).queryKey).toEqual([
      "hostA",
      "usage",
    ]);
    expect(usageKey.slice(0, 2)).toEqual(
      descriptorOf("usageKeys", "all", ["hostA"]).queryKey,
    );
    expect(
      descriptorOf("usageKeys", "list", ["hostA", 30, usage.client]).queryKey,
    ).not.toEqual(usageKey);
    await expect(
      descriptorOf("usageKeys", "list", ["hostA", 7, usage.client]).queryFn(),
    ).resolves.toEqual(usageSummary);
    expect(pathOf(usage.calls[0]?.url)).toBe("/api/usage");

    const prBody = projectPullRequestsFixture("p 1/x");
    const pr = captureHttp(prBody);
    const prKey = descriptorOf("projectPullRequestKeys", "list", [
      "hostA",
      "p 1/x",
      pr.client,
    ]).queryKey;
    expect(prKey).toEqual(["hostA", "project_pull_request", "list", "p 1/x"]);
    expect(
      descriptorOf("projectPullRequestKeys", "all", ["hostA"]).queryKey,
    ).toEqual(["hostA", "project_pull_request"]);
    expect(
      descriptorOf("projectPullRequestKeys", "all", ["hostA", "p 1/x"])
        .queryKey,
    ).toEqual(["hostA", "project_pull_request", "p 1/x"]);
    expect(
      descriptorOf("projectPullRequestKeys", "list", [
        "hostB",
        "p 1/x",
        pr.client,
      ]).queryKey,
    ).not.toEqual(prKey);
    expect(
      descriptorOf("projectPullRequestKeys", "list", ["hostA", "p2", pr.client])
        .queryKey,
    ).not.toEqual(prKey);
    expect(prKey).not.toEqual(
      descriptorOf("pullRequestKeys", "list", ["hostA", "t1"]).queryKey,
    );
    await expect(
      descriptorOf("projectPullRequestKeys", "list", [
        "hostA",
        "p 1/x",
        pr.client,
      ]).queryFn(),
    ).resolves.toEqual(prBody);
    expect(pr.calls[0]?.url).toBe(
      "https://host.example/api/projects/p%201%2Fx/pull-requests",
    );

    const issueBody = projectIssuesFixture("p2");
    const issues = captureHttp(issueBody);
    const issueKey = descriptorOf("projectIssueKeys", "list", [
      "hostA",
      "p2",
      issues.client,
    ]).queryKey;
    expect(issueKey).toEqual(["hostA", "project_issue", "list", "p2"]);
    expect(descriptorOf("projectIssueKeys", "all", ["hostA"]).queryKey).toEqual(
      ["hostA", "project_issue"],
    );
    expect(
      descriptorOf("projectIssueKeys", "list", ["hostB", "p2", issues.client])
        .queryKey,
    ).not.toEqual(issueKey);
    expect(
      descriptorOf("projectIssueKeys", "list", ["hostA", "p3", issues.client])
        .queryKey,
    ).not.toEqual(issueKey);
    expect(issueKey).not.toEqual(
      descriptorOf("projectPullRequestKeys", "list", ["hostA", "p2"]).queryKey,
    );
    await expect(
      descriptorOf("projectIssueKeys", "list", [
        "hostA",
        "p2",
        issues.client,
      ]).queryFn(),
    ).resolves.toEqual(issueBody);
    expect(pathOf(issues.calls[0]?.url)).toBe("/api/projects/p2/issues");
  });

  // REQ-016/AC-019: older hosts and fake clients omit every additive read.
  it("legacy_http_surface_without_additive_reads_still_drives_existing_queries", async () => {
    const projects = [project("p1")];
    const legacy = {
      listProjects: async () => projects,
    } as unknown as HttpClient;
    const names = Object.keys(legacy);
    for (const name of [
      "searchThreads",
      "getUsage",
      "getProjectPullRequests",
      "getProjectIssues",
    ]) {
      expect(names, name).not.toContain(name);
    }
    // Structural client contract: all four methods are optional, so this
    // assignment must remain valid for a legacy fake client.
    const surface: {
      listProjects: () => Promise<Project[]>;
      searchThreads?: (...args: unknown[]) => Promise<unknown>;
      getUsage?: (...args: unknown[]) => Promise<unknown>;
      getProjectPullRequests?: (...args: unknown[]) => Promise<unknown>;
      getProjectIssues?: (...args: unknown[]) => Promise<unknown>;
    } = legacy as unknown as {
      listProjects: () => Promise<Project[]>;
      searchThreads?: (...args: unknown[]) => Promise<unknown>;
      getUsage?: (...args: unknown[]) => Promise<unknown>;
      getProjectPullRequests?: (...args: unknown[]) => Promise<unknown>;
      getProjectIssues?: (...args: unknown[]) => Promise<unknown>;
    };
    expect(surface.searchThreads).toBeUndefined();
    expect(surface.getUsage).toBeUndefined();
    expect(surface.getProjectPullRequests).toBeUndefined();
    expect(surface.getProjectIssues).toBeUndefined();
    const definition = descriptorOf("projectKeys", "list", ["hostA", surface]);
    await expect(definition.queryFn()).resolves.toEqual(projects);
    expect(definition.queryKey).toEqual(["hostA", "project", "list"]);
  });
});

// --- project defaults, project init and bounded file search ---------------

type ProjectFlowHttp = {
  getProjectDefaults?: () => Promise<ProjectDefaultsResponse>;
  initProject?: (request: InitProjectRequest) => Promise<Project>;
  searchWorkspaceFiles?: (
    workspaceId: string,
    query: string,
    limit?: number,
  ) => Promise<FileSearchResponse>;
  searchProjectFiles?: (
    projectId: string,
    query: string,
    limit?: number,
  ) => Promise<FileSearchResponse>;
};

function projectFlowHttp(client: HttpClient): ProjectFlowHttp {
  return client as unknown as ProjectFlowHttp;
}

function fileSearchFixture(path: string, name: string): FileSearchResponse {
  return { entries: [{ path, name }], truncated: true };
}

/**
 * Query keys are package exports; the read name is discovered from the public
 * key groups so a differently named group still satisfies the same contract.
 */
function descriptorOfAny(
  candidates: Array<[string, string]>,
  args: unknown[],
): QueryDefinition {
  const failures: string[] = [];
  for (const [group, method] of candidates) {
    try {
      return descriptorOf(group, method, args);
    } catch (error) {
      failures.push(`${group}.${method}: ${String(error)}`);
    }
  }
  throw new Error(
    `no query key for ${candidates.map(([g, m]) => `${g}.${m}`).join(", ")}: ${failures.join(" | ")}`,
  );
}

describe("project defaults, project init and bounded file search reads", () => {
  it("http_client_reads_project_defaults_including_null", async () => {
    const defaults = { default_projects_dir: "/Users/dev/BraidProjects" };
    const withDefault = captureHttp(defaults);
    const reader = projectFlowHttp(withDefault.client);
    expect(
      typeof reader.getProjectDefaults,
      "HttpClient.getProjectDefaults",
    ).toBe("function");
    await expect(reader.getProjectDefaults!()).resolves.toEqual(defaults);
    expect(pathOf(withDefault.calls[0]?.url)).toBe("/api/projects/defaults");
    expect(withDefault.calls[0]?.init.method).toBe("GET");
    expect(headerValue(withDefault.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const withoutDefault = captureHttp({ default_projects_dir: null });
    await expect(
      projectFlowHttp(withoutDefault.client).getProjectDefaults!(),
    ).resolves.toEqual({ default_projects_dir: null });
    expect(pathOf(withoutDefault.calls[0]?.url)).toBe("/api/projects/defaults");
  });

  it("http_client_initializes_a_project_with_only_supplied_fields", async () => {
    const created = project("new-project");
    const full = captureHttp(created);
    const reader = projectFlowHttp(full.client);
    expect(typeof reader.initProject, "HttpClient.initProject").toBe(
      "function",
    );
    await expect(
      reader.initProject!({
        name: "new-project",
        parent_dir: "/Users/dev/BraidProjects",
        default_branch: "trunk",
      }),
    ).resolves.toEqual(created);
    expect(pathOf(full.calls[0]?.url)).toBe("/api/projects/init");
    expect(full.calls[0]?.init.method).toBe("POST");
    expect(JSON.parse(String(full.calls[0]?.init.body))).toEqual({
      name: "new-project",
      parent_dir: "/Users/dev/BraidProjects",
      default_branch: "trunk",
    });
    expect(headerValue(full.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const minimal = captureHttp(created);
    await projectFlowHttp(minimal.client).initProject!({ name: "new-project" });
    expect(JSON.parse(String(minimal.calls[0]?.init.body))).toEqual({
      name: "new-project",
    });
  });

  it("http_client_searches_workspace_and_project_files_with_optional_limit", async () => {
    const workspaceResult = fileSearchFixture("docs/readme.md", "readme.md");
    const workspace = captureHttp(workspaceResult);
    const workspaceReader = projectFlowHttp(workspace.client);
    expect(
      typeof workspaceReader.searchWorkspaceFiles,
      "HttpClient.searchWorkspaceFiles",
    ).toBe("function");
    await expect(
      workspaceReader.searchWorkspaceFiles!("ws1", "readme", 10),
    ).resolves.toEqual(workspaceResult);
    const workspaceUrl = new URL(String(workspace.calls[0]?.url));
    expect(workspaceUrl.pathname).toBe("/api/workspaces/ws1/files/search");
    expect(workspace.calls[0]?.init.method).toBe("GET");
    expect(Object.fromEntries(workspaceUrl.searchParams.entries())).toEqual({
      q: "readme",
      limit: "10",
    });
    expect(headerValue(workspace.calls[0]?.init, "Authorization")).toBe(
      "Bearer device-token",
    );

    const workspaceMinimal = captureHttp(workspaceResult);
    await projectFlowHttp(workspaceMinimal.client).searchWorkspaceFiles!(
      "ws1",
      "readme",
    );
    const minimalUrl = new URL(String(workspaceMinimal.calls[0]?.url));
    expect(minimalUrl.pathname).toBe("/api/workspaces/ws1/files/search");
    expect(Array.from(minimalUrl.searchParams.keys())).toEqual(["q"]);
    expect(minimalUrl.searchParams.get("q")).toBe("readme");

    const projectResult = fileSearchFixture("src/readme.ts", "readme.ts");
    const project = captureHttp(projectResult);
    const projectReader = projectFlowHttp(project.client);
    expect(
      typeof projectReader.searchProjectFiles,
      "HttpClient.searchProjectFiles",
    ).toBe("function");
    await expect(
      projectReader.searchProjectFiles!("p1", "readme", 25),
    ).resolves.toEqual(projectResult);
    const projectUrl = new URL(String(project.calls[0]?.url));
    expect(projectUrl.pathname).toBe("/api/projects/p1/files/search");
    expect(project.calls[0]?.init.method).toBe("GET");
    expect(Object.fromEntries(projectUrl.searchParams.entries())).toEqual({
      q: "readme",
      limit: "25",
    });
  });

  it("project_and_file_search_query_keys_are_stable_and_input_scoped", async () => {
    const defaultsBody = { default_projects_dir: null };
    const defaults = captureHttp(defaultsBody);
    const defaultsKey = descriptorOfAny(
      [
        ["projectKeys", "defaults"],
        ["projectDefaultsKeys", "get"],
        ["projectDefaultsKeys", "read"],
        ["projectDefaultsKeys", "list"],
      ],
      ["hostA", defaults.client],
    ).queryKey;
    expect(Array.isArray(defaultsKey)).toBe(true);
    expect(defaultsKey[0]).toBe("hostA");
    expect(String(defaultsKey[1]).toLowerCase()).toContain("default");
    expect(
      descriptorOfAny(
        [
          ["projectKeys", "defaults"],
          ["projectDefaultsKeys", "get"],
          ["projectDefaultsKeys", "read"],
          ["projectDefaultsKeys", "list"],
        ],
        ["hostA", defaults.client],
      ).queryKey,
    ).toEqual(defaultsKey);
    await expect(
      descriptorOfAny(
        [
          ["projectKeys", "defaults"],
          ["projectDefaultsKeys", "get"],
          ["projectDefaultsKeys", "read"],
          ["projectDefaultsKeys", "list"],
        ],
        ["hostA", defaults.client],
      ).queryFn(),
    ).resolves.toEqual(defaultsBody);
    expect(pathOf(defaults.calls[0]?.url)).toBe("/api/projects/defaults");

    const workspaceBody = fileSearchFixture("docs/readme.md", "readme.md");
    const workspace = captureHttp(workspaceBody);
    const workspaceCandidates: Array<[string, string]> = [
      ["fileSearchKeys", "workspace"],
      ["fileSearchKeys", "workspaceFiles"],
      ["workspaceKeys", "searchFiles"],
      ["workspaceKeys", "search"],
    ];
    const workspaceKey = descriptorOfAny(workspaceCandidates, [
      "hostA",
      "ws1",
      "readme",
      10,
      workspace.client,
    ]).queryKey;
    expect(Array.isArray(workspaceKey)).toBe(true);
    expect(workspaceKey[0]).toBe("hostA");
    expect(JSON.stringify(workspaceKey)).toContain("ws1");
    expect(JSON.stringify(workspaceKey)).toContain("readme");
    expect(
      descriptorOfAny(workspaceCandidates, [
        "hostA",
        "ws1",
        "readme",
        10,
        workspace.client,
      ]).queryKey,
    ).toEqual(workspaceKey);
    expect(
      descriptorOfAny(workspaceCandidates, [
        "hostA",
        "ws2",
        "readme",
        10,
        workspace.client,
      ]).queryKey,
    ).not.toEqual(workspaceKey);
    expect(
      descriptorOfAny(workspaceCandidates, [
        "hostA",
        "ws1",
        "other",
        10,
        workspace.client,
      ]).queryKey,
    ).not.toEqual(workspaceKey);
    await expect(
      descriptorOfAny(workspaceCandidates, [
        "hostA",
        "ws1",
        "readme",
        10,
        workspace.client,
      ]).queryFn(),
    ).resolves.toEqual(workspaceBody);
    expect(pathOf(workspace.calls[0]?.url)).toBe(
      "/api/workspaces/ws1/files/search",
    );

    const projectBody = fileSearchFixture("src/readme.ts", "readme.ts");
    const project = captureHttp(projectBody);
    const projectCandidates: Array<[string, string]> = [
      ["fileSearchKeys", "project"],
      ["fileSearchKeys", "projectFiles"],
      ["projectKeys", "searchFiles"],
      ["projectKeys", "search"],
    ];
    const projectKey = descriptorOfAny(projectCandidates, [
      "hostA",
      "p1",
      "readme",
      10,
      project.client,
    ]).queryKey;
    expect(Array.isArray(projectKey)).toBe(true);
    expect(projectKey[0]).toBe("hostA");
    expect(JSON.stringify(projectKey)).toContain("p1");
    expect(JSON.stringify(projectKey)).toContain("readme");
    expect(
      descriptorOfAny(projectCandidates, [
        "hostA",
        "p1",
        "readme",
        10,
        project.client,
      ]).queryKey,
    ).toEqual(projectKey);
    expect(
      descriptorOfAny(projectCandidates, [
        "hostA",
        "p2",
        "readme",
        10,
        project.client,
      ]).queryKey,
    ).not.toEqual(projectKey);
    expect(
      descriptorOfAny(projectCandidates, [
        "hostA",
        "p1",
        "other",
        10,
        project.client,
      ]).queryKey,
    ).not.toEqual(projectKey);
    expect(projectKey).not.toEqual(workspaceKey);
    await expect(
      descriptorOfAny(projectCandidates, [
        "hostA",
        "p1",
        "readme",
        10,
        project.client,
      ]).queryFn(),
    ).resolves.toEqual(projectBody);
    expect(pathOf(project.calls[0]?.url)).toBe("/api/projects/p1/files/search");
  });
});

// --- subagent projection and history --------------------------------------
//
// Expected store surface: summaries live in `subagentRunsByThread[threadId]`,
// history items in `subagentItemsByRun[subagentId]`, and the reconnect history
// read is applied through `applySubagentHistory(hostId, threadId, result)`.
// Items are deduplicated by `sequence` and rendered in `ordinal` order.

function subagentCapabilities(
  overrides: Partial<SubagentCapabilities> = {},
): SubagentCapabilities {
  return {
    native_child_events: true,
    steer: false,
    cancel: false,
    child_approval: false,
    session_fork: false,
    ...overrides,
  };
}

function subagentRun(overrides: Partial<SubagentRun> = {}): SubagentRun {
  return {
    subagent_id: "sa-1",
    thread_id: "thread-1",
    parent_turn_id: "turn-1",
    parent_tool_call_id: "tool-1",
    provider: "opencode",
    model: "opencode-model-1",
    title: "Auth audit",
    prompt: "audit the auth flow",
    status: "running",
    progress: "Reading auth module",
    result_preview: null,
    error_code: null,
    started_at: 1_000,
    finished_at: null,
    capabilities: subagentCapabilities(),
    item_count: 0,
    last_sequence: 0,
    isolated_browser_only: false,
    ...overrides,
  };
}

function subagentSummary(
  overrides: Partial<SubagentSummary> = {},
): SubagentSummary {
  const summary: SubagentSummary & { prompt?: string } = {
    ...subagentRun(overrides),
  };
  delete summary.prompt;
  return summary;
}

function subagentItem(
  sequence: number,
  overrides: Partial<SubagentItem> = {},
): SubagentItem {
  return {
    item_id: `item-${sequence}`,
    ordinal: sequence,
    sequence,
    kind: "message",
    text: `child text ${sequence}`,
    text_truncated: false,
    blob_sha256: null,
    created_at: sequence,
    ...overrides,
  };
}

type SubagentStoreApi = BraidStoreApi & {
  applySubagentHistory?: (
    hostId: string,
    threadId: string,
    result: SubagentHistoryResult,
    options?: { complete?: boolean },
  ) => void;
};

type SubagentHostState = {
  subagentRunsByThread?: Record<string, SubagentSummary[]>;
  subagentItemsByRun?: Record<string, SubagentItem[]>;
  subagentHistoryCompleteByRun?: Record<string, true>;
  turnsByThread: Record<string, Turn[]>;
  queuedTurns: Record<string, Turn[]>;
  approvalsByThread: Record<string, Approval[]>;
  hotByThread: Record<string, TurnHotSnapshot>;
  lastSeqByThread: Record<string, number>;
};

function asSubagentHost(
  store: BraidStoreApi,
  hostId: string,
): SubagentHostState {
  return hostState(store, hostId) as unknown as SubagentHostState;
}

function applySubagentHistory(
  store: BraidStoreApi,
  hostId: string,
  threadId: string,
  result: SubagentHistoryResult,
  options?: { complete?: boolean },
): void {
  const extended = store as SubagentStoreApi;
  expect(
    typeof extended.applySubagentHistory,
    "store.applySubagentHistory",
  ).toBe("function");
  extended.applySubagentHistory?.(hostId, threadId, result, options);
}

/** Parent slices a child history read must never disturb. */
function parentSlices(store: BraidStoreApi, hostId: string): string {
  const host = asSubagentHost(store, hostId);
  return JSON.stringify({
    turnsByThread: host.turnsByThread,
    queuedTurns: host.queuedTurns,
    approvalsByThread: host.approvalsByThread,
    hotByThread: host.hotByThread,
    lastSeqByThread: host.lastSeqByThread,
  });
}

function subagentEvent(
  seq: number,
  threadId: string,
  event: ServerEvent,
): EventEnvelope {
  return { seq, stream_id: `thread:${threadId}`, event };
}

describe("subagent projection and history", () => {
  it("subagent_snapshot_started_delta_and_completed_project_per_thread_and_host", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "thread-1", {
      thread: thread("thread-1"),
      turns: [turn("turn-1", "thread-1")],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      committed_seq: 1,
      hot: null,
      subagents: [
        subagentSummary({ subagent_id: "sa-1" }),
        subagentSummary({ subagent_id: "sa-2", parent_turn_id: "turn-2" }),
      ],
    });

    const host = asSubagentHost(store, "hostA");
    expect(
      host.subagentRunsByThread?.["thread-1"]?.map((run) => run.subagent_id),
    ).toEqual(["sa-1", "sa-2"]);
    expect(host.subagentRunsByThread?.["thread-1"]?.[1]?.parent_turn_id).toBe(
      "turn-2",
    );

    store.applyEvent(
      "hostA",
      subagentEvent(5, "thread-1", {
        type: "subagent_started",
        run: subagentRun({ subagent_id: "sa-3" }),
      }),
    );
    store.applyEvent(
      "hostA",
      subagentEvent(6, "thread-1", {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-3",
        item: subagentItem(1, { kind: "tool", text: "Ran cargo test" }),
      }),
    );
    store.applyEvent(
      "hostA",
      subagentEvent(7, "thread-1", {
        type: "subagent_completed",
        thread_id: "thread-1",
        run: subagentRun({
          subagent_id: "sa-3",
          status: "completed",
          finished_at: 9_000,
          progress: null,
          result_preview: "audit done",
          item_count: 1,
          last_sequence: 1,
        }),
      }),
    );

    const projected = asSubagentHost(store, "hostA");
    expect(
      projected.subagentRunsByThread?.["thread-1"]?.map(
        (run) => run.subagent_id,
      ),
    ).toEqual(["sa-1", "sa-2", "sa-3"]);
    const completed = projected.subagentRunsByThread?.["thread-1"]?.find(
      (run) => run.subagent_id === "sa-3",
    );
    expect(completed).toMatchObject({
      status: "completed",
      result_preview: "audit done",
      parent_turn_id: "turn-1",
      finished_at: 9_000,
    });
    expect(
      projected.subagentItemsByRun?.["sa-3"]?.map((item) => item.text),
    ).toEqual(["Ran cargo test"]);
    expect(asSubagentHost(store, "hostB").subagentRunsByThread).toBeUndefined();
  });

  it("subagent_replay_below_the_snapshot_watermark_keeps_a_finished_run_finished", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "thread-1", {
      thread: thread("thread-1"),
      turns: [turn("turn-1", "thread-1")],
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      committed_seq: 20,
      hot: null,
      subagents: [
        subagentSummary({
          subagent_id: "sa-1",
          status: "completed",
          finished_at: 9_000,
          progress: null,
        }),
      ],
    });
    const run = () =>
      asSubagentHost(store, "hostA").subagentRunsByThread?.["thread-1"]?.find(
        (summary) => summary.subagent_id === "sa-1",
      );

    // A subscription replays committed frames after the authoritative
    // snapshot. These frames predate it, so neither may override it.
    store.applyEvent(
      "hostA",
      subagentEvent(8, "thread-1", {
        type: "subagent_started",
        run: subagentRun({ status: "running", finished_at: null }),
      }),
    );
    store.applyEvent(
      "hostA",
      subagentEvent(9, "thread-1", {
        type: "subagent_completed",
        thread_id: "thread-1",
        run: subagentRun({ status: "cancelled", finished_at: 9_500 }),
      }),
    );
    expect(run()).toMatchObject({ status: "completed", finished_at: 9_000 });

    // A live follow-up round carries a sequence past the watermark and is
    // allowed to reopen the same run.
    store.applyEvent(
      "hostA",
      subagentEvent(21, "thread-1", {
        type: "subagent_started",
        run: subagentRun({ status: "running", finished_at: null }),
      }),
    );
    expect(run()).toMatchObject({ status: "running", finished_at: null });
  });

  it("subagent_history_orders_by_ordinal_and_applies_a_snapshot_item_once", () => {
    const store = createBraidStore();
    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({ item_count: 3, last_sequence: 3 }),
      items: [
        subagentItem(2),
        subagentItem(1),
        subagentItem(3, { kind: "tool", text: "tool item 3" }),
      ],
    });

    const projected = asSubagentHost(store, "hostA");
    expect(
      projected.subagentItemsByRun?.["sa-1"]?.map((item) => item.ordinal),
    ).toEqual([1, 2, 3]);
    expect(projected.subagentHistoryCompleteByRun?.["sa-1"]).toBe(true);

    // The reconnect snapshot already carried sequence 2; its replay must not
    // append a second copy of the same text item.
    store.applyEvent(
      "hostA",
      subagentEvent(5, "thread-1", {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-1",
        item: subagentItem(2, { text: "child text 2" }),
      }),
    );
    expect(projected.subagentItemsByRun?.["sa-1"]).toHaveLength(3);

    // A tool item already present in the snapshot is dropped the same way.
    store.applyEvent(
      "hostA",
      subagentEvent(6, "thread-1", {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-1",
        item: subagentItem(3, { kind: "tool", text: "tool item 3" }),
      }),
    );
    expect(projected.subagentItemsByRun?.["sa-1"]).toHaveLength(3);

    store.applyEvent(
      "hostA",
      subagentEvent(7, "thread-1", {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-1",
        item: subagentItem(4),
      }),
    );
    expect(
      asSubagentHost(store, "hostA").subagentItemsByRun?.["sa-1"]?.map(
        (item) => item.sequence,
      ),
    ).toEqual([1, 2, 3, 4]);
  });

  it("subagent_item_cap_trims_oldest_and_keeps_newest_tail", () => {
    const store = createBraidStore();
    const overflow = MAX_SUBAGENT_ITEMS_PER_RUN + 5;
    const items = Array.from({ length: overflow }, (_, index) =>
      subagentItem(index + 1, {
        kind: index % 3 === 0 ? "tool" : "message",
      }),
    );
    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({ item_count: overflow, last_sequence: overflow }),
      items,
    });
    const capped =
      asSubagentHost(store, "hostA").subagentItemsByRun?.["sa-1"] ?? [];
    expect(capped).toHaveLength(MAX_SUBAGENT_ITEMS_PER_RUN);
    expect(capped[0]?.sequence).toBe(6);
    expect(capped.at(-1)?.sequence).toBe(overflow);

    store.applyEvent(
      "hostA",
      subagentEvent(10, "thread-1", {
        type: "subagent_delta",
        thread_id: "thread-1",
        subagent_id: "sa-1",
        item: subagentItem(overflow + 1),
      }),
    );
    const after =
      asSubagentHost(store, "hostA").subagentItemsByRun?.["sa-1"] ?? [];
    expect(after).toHaveLength(MAX_SUBAGENT_ITEMS_PER_RUN);
    expect(after[0]?.sequence).toBe(7);
    expect(after.at(-1)?.sequence).toBe(overflow + 1);
  });

  it("subagent_history_completion_marker_survives_reruns_until_a_new_round_or_run_removal", () => {
    const store = createBraidStore();
    const snapshot = (subagents: SubagentSummary[]) =>
      store.applySnapshot("hostA", "thread-1", {
        thread: thread("thread-1"),
        turns: [turn("turn-1", "thread-1")],
        queued_turns: [],
        approvals: [],
        action_approvals: [],
        attachments: [],
        committed_seq: 1,
        hot: null,
        subagents,
      });
    snapshot([
      subagentSummary({ subagent_id: "sa-1", item_count: 1, last_sequence: 1 }),
      subagentSummary({ subagent_id: "sa-2", item_count: 1, last_sequence: 1 }),
    ]);
    const complete = () =>
      asSubagentHost(store, "hostA").subagentHistoryCompleteByRun;

    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({
        subagent_id: "sa-1",
        item_count: 1,
        last_sequence: 1,
      }),
      items: [subagentItem(1)],
    });
    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({
        subagent_id: "sa-2",
        item_count: 1,
        last_sequence: 1,
      }),
      items: [subagentItem(1)],
    });
    expect(complete()).toEqual({ "sa-1": true, "sa-2": true });

    // Re-applying the same run's history keeps the marker stable.
    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({
        subagent_id: "sa-1",
        item_count: 2,
        last_sequence: 2,
      }),
      items: [subagentItem(1), subagentItem(2)],
    });
    expect(complete()).toEqual({ "sa-1": true, "sa-2": true });

    // A live reopen/new round clears only that run's completion marker.
    store.applyEvent(
      "hostA",
      subagentEvent(5, "thread-1", {
        type: "subagent_started",
        run: subagentRun({
          subagent_id: "sa-1",
          item_count: 1,
          last_sequence: 1,
        }),
      }),
    );
    expect(complete()).toEqual({ "sa-2": true });

    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({
        subagent_id: "sa-1",
        item_count: 1,
        last_sequence: 1,
      }),
      items: [subagentItem(1)],
    });
    expect(complete()).toEqual({ "sa-1": true, "sa-2": true });

    // A snapshot that drops a run also drops its marker while keeping the
    // marker of the run it still lists with the same cursor.
    snapshot([
      subagentSummary({ subagent_id: "sa-1", item_count: 1, last_sequence: 1 }),
    ]);
    expect(complete()).toEqual({ "sa-1": true });

    // Deleting the thread clears the remaining marker.
    store.applyEvent(
      "hostA",
      envelope(9, "thread-1", {
        type: "thread_deleted",
        thread_id: "thread-1",
      } as unknown as ServerEvent),
    );
    expect(complete()).toEqual({});
  });

  it("subagent_history_completion_marker_is_cleared_by_cursor_advance_reset_and_incomplete_reads", () => {
    const store = createBraidStore();
    const snapshot = (
      subagents: SubagentSummary[],
      extra: Partial<ThreadSubscribeResult> = {},
      options?: { reset?: boolean },
    ) =>
      store.applySnapshot(
        "hostA",
        "thread-1",
        {
          thread: thread("thread-1"),
          turns: [turn("turn-1", "thread-1")],
          queued_turns: [],
          approvals: [],
          action_approvals: [],
          attachments: [],
          committed_seq: 1,
          hot: null,
          subagents,
          ...extra,
        },
        options,
      );
    const complete = () =>
      asSubagentHost(store, "hostA").subagentHistoryCompleteByRun;
    const currentRun = (overrides: Partial<SubagentSummary> = {}) =>
      subagentSummary({
        subagent_id: "sa-1",
        item_count: 1,
        last_sequence: 1,
        ...overrides,
      });

    snapshot([currentRun()]);
    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({ item_count: 1, last_sequence: 1 }),
      items: [subagentItem(1)],
    });
    expect(complete()).toEqual({ "sa-1": true });

    // A snapshot with the same run cursor preserves the marker.
    snapshot([currentRun()]);
    expect(complete()).toEqual({ "sa-1": true });

    // A snapshot whose run cursor advanced clears it.
    snapshot([currentRun({ item_count: 2, last_sequence: 2 })]);
    expect(complete()).toEqual({});

    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({ item_count: 2, last_sequence: 2 }),
      items: [subagentItem(1), subagentItem(2)],
    });
    expect(complete()).toEqual({ "sa-1": true });

    // An explicit reset clears the marker even with an unchanged cursor.
    snapshot(
      [currentRun({ item_count: 2, last_sequence: 2 })],
      {},
      {
        reset: true,
      },
    );
    expect(complete()).toEqual({});

    applySubagentHistory(store, "hostA", "thread-1", {
      run: subagentRun({ item_count: 2, last_sequence: 2 }),
      items: [subagentItem(1), subagentItem(2)],
    });
    expect(complete()).toEqual({ "sa-1": true });

    // A replay-truncated snapshot clears it the same way.
    snapshot([currentRun({ item_count: 2, last_sequence: 2 })], {
      replay_truncated: true,
    });
    expect(complete()).toEqual({});

    // An incomplete history read does not mark the run complete.
    applySubagentHistory(
      store,
      "hostA",
      "thread-1",
      {
        run: subagentRun({ item_count: 2, last_sequence: 2 }),
        items: [subagentItem(1)],
      },
      { complete: false },
    );
    expect(complete()).toEqual({});
  });

  it("subagent_reconnect_with_a_bounded_snapshot_and_replay_converges", () => {
    const snapshot = (store: BraidStoreApi) =>
      store.applySnapshot("hostA", "thread-1", {
        thread: thread("thread-1"),
        turns: [turn("turn-1", "thread-1")],
        queued_turns: [],
        approvals: [approval("ap-1", "thread-1", "turn-1")],
        action_approvals: [],
        attachments: [],
        committed_seq: 1,
        hot: hotSnapshot("turn-1", 2, "parent answer"),
        subagents: [subagentSummary({ item_count: 5, last_sequence: 5 })],
      });

    const reconnecting = createBraidStore();
    snapshot(reconnecting);
    const parentBefore = parentSlices(reconnecting, "hostA");
    applySubagentHistory(reconnecting, "hostA", "thread-1", {
      run: subagentRun({ item_count: 4, last_sequence: 4 }),
      items: [
        subagentItem(1),
        subagentItem(2),
        subagentItem(3),
        subagentItem(4),
      ],
    });
    for (const sequence of [3, 4, 5]) {
      reconnecting.applyEvent(
        "hostA",
        subagentEvent(10 + sequence, "thread-1", {
          type: "subagent_delta",
          thread_id: "thread-1",
          subagent_id: "sa-1",
          item: subagentItem(sequence),
        }),
      );
    }
    expect(parentSlices(reconnecting, "hostA")).toBe(parentBefore);

    const reference = createBraidStore();
    snapshot(reference);
    applySubagentHistory(reference, "hostA", "thread-1", {
      run: subagentRun({ item_count: 5, last_sequence: 5 }),
      items: [
        subagentItem(1),
        subagentItem(2),
        subagentItem(3),
        subagentItem(4),
        subagentItem(5),
      ],
    });

    expect(
      asSubagentHost(reconnecting, "hostA").subagentItemsByRun?.["sa-1"],
    ).toEqual(asSubagentHost(reference, "hostA").subagentItemsByRun?.["sa-1"]);
    expect(
      asSubagentHost(reference, "hostA").subagentItemsByRun?.["sa-1"],
    ).toHaveLength(5);
  });

  it("rpc_client_subagent_history_forwards_the_cursor_and_returns_ordered_items", async () => {
    type HistoryClient = {
      subagentHistory?: (
        threadId: string,
        subagentId: string,
        afterSequence?: number,
      ) => Promise<SubagentHistoryResult>;
    };

    const sockets: FakeWebSocket[] = [];
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket: (url, protocols) => {
        const socket = new FakeWebSocket(url, protocols);
        socket.reply = (frame) =>
          socket.deliver({
            jsonrpc: "2.0",
            id: frame.id,
            result: { host: hostDescriptor("hostA"), session_id: "s1" },
          });
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      },
    });
    await expect(client.connect()).resolves.toMatchObject({ host_id: "hostA" });

    const history = client as unknown as HistoryClient;
    expect(typeof history.subagentHistory, "RpcClient.subagentHistory").toBe(
      "function",
    );

    const result: SubagentHistoryResult = {
      run: subagentRun({ item_count: 2, last_sequence: 2 }),
      items: [subagentItem(1), subagentItem(2)],
    };
    const first = history.subagentHistory?.("thread-1", "sa-1");
    await flush();
    const socket = sockets[0];
    if (!socket) throw new Error("socket missing");
    const firstFrame = socket.sent.find(
      (frame) => frame.method === "subagent_history",
    );
    expect(firstFrame?.params).toEqual({
      thread_id: "thread-1",
      subagent_id: "sa-1",
      after_sequence: null,
    });
    socket.deliver({ jsonrpc: "2.0", id: firstFrame?.id, result });
    await expect(first).resolves.toEqual(result);

    const second = history.subagentHistory?.("thread-1", "sa-1", 2);
    await flush();
    const secondFrame = socket.sent
      .filter((frame) => frame.method === "subagent_history")
      .at(-1);
    expect(secondFrame?.params).toEqual({
      thread_id: "thread-1",
      subagent_id: "sa-1",
      after_sequence: 2,
    });
    socket.deliver({
      jsonrpc: "2.0",
      id: secondFrame?.id,
      result: { run: result.run, items: [] },
    });
    await expect(second).resolves.toEqual({ run: result.run, items: [] });
  });
});

describe("browser session cache cleanup", () => {
  function hostFacts(): BrowserHostFacts {
    return {
      facts: [],
      final_url: null,
      origin: null,
      navigation_hops: [],
      blocked_redirect_count: 0,
      uploads_cleared: false,
      masked: false,
      download_path: null,
      screenshot_blob_sha256: null,
    };
  }

  function browserSession(sessionId: string): BrowserSession {
    return {
      session_id: sessionId,
      space_id: "space-1",
      thread_id: null,
      target_id: null,
      url: "https://example.test",
      title: sessionId,
      favicon_url: null,
      muted: false,
      loading: false,
      discarded: null,
      status: "active",
      last_snapshot_id: null,
      last_error: null,
      created_at: 1,
      updated_at: 1,
    };
  }

  function browserLease(sessionId: string): ControlLease {
    return {
      session_id: sessionId,
      lease_id: `lease-${sessionId}`,
      owner_kind: "agent",
      owner_id: "agent-1",
      fencing_token: 1,
      status: "active",
      acquired_at: 1,
      expires_at: 2,
      updated_at: 1,
    };
  }

  function browserPrompt(sessionId: string): BrowserPagePrompt {
    return {
      prompt_id: `prompt-${sessionId}`,
      session_id: sessionId,
      kind: "alert",
      message: "hello",
      default_value: null,
      origin: null,
      permission: null,
      created_at: 1,
    };
  }

  function browserDownload(sessionId: string): BrowserDownload {
    return {
      download_id: `download-${sessionId}`,
      session_id: sessionId,
      url: "https://example.test/file",
      redirect_origin: null,
      filename: "file.txt",
      mime: "text/plain",
      size_bytes: 1,
      total_bytes: null,
      received_bytes: null,
      guid: null,
      sandbox_path: "/tmp/file.txt",
      status: "completed",
      approval_id: null,
      created_at: 1,
      updated_at: 1,
    };
  }

  function browserAction(sessionId: string): BrowserAction {
    return {
      action_id: `action-${sessionId}`,
      session_id: sessionId,
      turn_id: null,
      actor: "agent",
      tool: "snapshot",
      origin: "https://example.test",
      action_kind: "snapshot",
      input_digest: "digest",
      result_status: "ok",
      host_facts: hostFacts(),
      approval_id: null,
      trace_id: "trace-1",
      started_at: 1,
      finished_at: 2,
    };
  }

  function browserApproval(sessionId: string): BrowserApproval {
    return {
      approval_id: `approval-${sessionId}`,
      session_id: sessionId,
      thread_id: null,
      turn_id: null,
      action_kind: "download_file",
      target_origin: "https://example.test",
      payload_summary: null,
      status: "pending",
      decided_by: null,
      created_at: 1,
      decided_at: null,
    };
  }

  function browserSubagentRun(sessionId: string): BrowserSubagentRun {
    return {
      run_id: `run-${sessionId}`,
      space_id: "space-1",
      session_id: sessionId,
      project_id: null,
      thread_id: null,
      parent_turn_id: null,
      actor: "agent",
      task: "inspect",
      status: "running",
      fencing_token: null,
      isolated_tools_only: true,
      step_count: 1,
      final_url: "https://example.test",
      untrusted_summary: null,
      host_facts: {
        visited_origins: [],
        blocked_origins: [],
        denied_approvals: 0,
        masked_pages: 0,
        uploads_cleared: 0,
        action_count: 0,
        final_url: "https://example.test",
        screenshot_blob_sha256s: [],
      },
      screenshot_blob_sha256s: [],
      error: null,
      created_at: 1,
      updated_at: 1,
      finished_at: null,
    };
  }

  function browserSubagentStep(sessionId: string): BrowserSubagentStep {
    return {
      step_id: `step-${sessionId}`,
      run_id: `run-${sessionId}`,
      seq: 1,
      tool: "snapshot",
      origin: "https://example.test",
      status: "ok",
      summary: "snapshot",
      console_errors: null,
      screenshot_blob_sha256: null,
      host_facts: hostFacts(),
      created_at: 1,
      duration_ms: 1,
    };
  }

  it("remove_browser_session_cleans_session_scoped_caches_subagents_steps_and_approvals", () => {
    const store = createBraidStore();
    for (const sessionId of ["s1", "s2"]) {
      store.upsertBrowserSession("hostA", browserSession(sessionId));
      store.setBrowserLease("hostA", sessionId, browserLease(sessionId));
      store.setBrowserAgentCursor("hostA", sessionId, {
        x: 1,
        y: 2,
        action_kind: null,
        label: null,
        timestamp_ms: 1,
      });
      store.setBrowserPrompts("hostA", sessionId, [browserPrompt(sessionId)]);
      store.setBrowserDownloads("hostA", sessionId, [
        browserDownload(sessionId),
      ]);
      store.setBrowserAudit("hostA", sessionId, [browserAction(sessionId)]);
      store.setBrowserNetwork("hostA", sessionId, {
        entries: [],
        console: [],
      });
      store.setBrowserApproval("hostA", browserApproval(sessionId));
      store.upsertBrowserSubagent("hostA", browserSubagentRun(sessionId));
      store.upsertBrowserSubagentStep(
        "hostA",
        `run-${sessionId}`,
        browserSubagentStep(sessionId),
      );
    }

    store.removeBrowserSession("hostA", "s1");
    const browser = hostState(store)?.browser;
    expect(browser?.sessions.map((item) => item.session_id)).toEqual(["s2"]);
    expect(browser?.leasesBySessionId).not.toHaveProperty("s1");
    expect(browser?.leasesBySessionId).toHaveProperty("s2");
    expect(browser?.agentCursorBySessionId).not.toHaveProperty("s1");
    expect(browser?.agentCursorBySessionId).toHaveProperty("s2");
    expect(browser?.promptsBySessionId).not.toHaveProperty("s1");
    expect(browser?.promptsBySessionId).toHaveProperty("s2");
    expect(browser?.downloadsBySessionId).not.toHaveProperty("s1");
    expect(browser?.downloadsBySessionId).toHaveProperty("s2");
    expect(browser?.auditBySessionId).not.toHaveProperty("s1");
    expect(browser?.auditBySessionId).toHaveProperty("s2");
    expect(browser?.networkBySessionId).not.toHaveProperty("s1");
    expect(browser?.networkBySessionId).toHaveProperty("s2");
    expect(Object.keys(browser?.subagentsById ?? {})).toEqual(["run-s2"]);
    expect(Object.keys(browser?.subagentStepsByRunId ?? {})).toEqual([
      "run-s2",
    ]);
    expect(Object.keys(browser?.approvalsById ?? {})).toEqual(["approval-s2"]);

    store.removeBrowserSession("hostA", "s1");
    expect(
      hostState(store)?.browser.sessions.map((item) => item.session_id),
    ).toEqual(["s2"]);
    expect(hostState(store)?.browser.approvalsById).toHaveProperty(
      "approval-s2",
    );
  });

  it("remove_browser_session_prunes_stale_caches_when_session_row_is_absent", () => {
    const store = createBraidStore();
    const sessionId = "stale";
    store.setBrowserLease("hostA", sessionId, browserLease(sessionId));
    store.setBrowserAgentCursor("hostA", sessionId, {
      x: 1,
      y: 2,
      action_kind: null,
      label: null,
      timestamp_ms: 1,
    });
    store.setBrowserPrompts("hostA", sessionId, [browserPrompt(sessionId)]);
    store.setBrowserDownloads("hostA", sessionId, [browserDownload(sessionId)]);
    store.setBrowserAudit("hostA", sessionId, [browserAction(sessionId)]);
    store.setBrowserNetwork("hostA", sessionId, { entries: [], console: [] });
    store.setBrowserApproval("hostA", browserApproval(sessionId));
    store.upsertBrowserSubagent("hostA", browserSubagentRun(sessionId));
    store.upsertBrowserSubagentStep(
      "hostA",
      `run-${sessionId}`,
      browserSubagentStep(sessionId),
    );

    store.removeBrowserSession("hostA", sessionId);
    const browser = hostState(store)?.browser;
    expect(browser?.sessions).toEqual([]);
    expect(browser?.leasesBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.agentCursorBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.promptsBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.downloadsBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.auditBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.networkBySessionId).not.toHaveProperty(sessionId);
    expect(browser?.subagentsById).toEqual({});
    expect(browser?.subagentStepsByRunId).toEqual({});
    expect(browser?.approvalsById).toEqual({});

    const before = hostState(store);
    store.removeBrowserSession("hostA", sessionId);
    expect(hostState(store)).toBe(before);
  });
});

describe("new thread shortcut preference", () => {
  const preferencesKey = "braid.preferences";

  function rawShortcut() {
    const raw = window.localStorage.getItem(preferencesKey);
    if (!raw) {
      return undefined;
    }
    return (JSON.parse(raw) as { shortcuts?: { newThread?: unknown } })
      .shortcuts?.newThread;
  }

  it("new_thread_shortcut_round_trips_and_normalizes_case", () => {
    const store = createBraidStore();
    store.setPreferences({ shortcuts: { newThread: "mod+shift+n" } });

    expect(store.getState().preferences.shortcuts?.newThread).toBe(
      "Mod+Shift+N",
    );
    expect(rawShortcut()).toBe("Mod+Shift+N");
    expect(createBraidStore().getState().preferences.shortcuts?.newThread).toBe(
      "Mod+Shift+N",
    );
  });

  it("composer_undo_shortcut_round_trips_and_keeps_siblings_when_invalid", () => {
    const store = createBraidStore();
    store.setPreferences({ shortcuts: { composerUndo: "mod+z" } });

    expect(store.getState().preferences.shortcuts?.composerUndo).toBe("Mod+Z");
    const stored = JSON.parse(
      window.localStorage.getItem(preferencesKey) ?? "{}",
    ) as { shortcuts?: { composerUndo?: unknown } };
    expect(stored.shortcuts?.composerUndo).toBe("Mod+Z");
    expect(
      createBraidStore().getState().preferences.shortcuts?.composerUndo,
    ).toBe("Mod+Z");

    store.setPreferences({ shortcuts: { newThread: "Mod+Shift+T" } });
    expect(store.getState().preferences.shortcuts).toEqual({
      composerUndo: "Mod+Z",
      newThread: "Mod+Shift+T",
    });

    store.setPreferences({ shortcuts: { composerUndo: "Mod+Space" } });
    expect(
      store.getState().preferences.shortcuts?.composerUndo,
    ).toBeUndefined();
    expect(store.getState().preferences.shortcuts?.newThread).toBe(
      "Mod+Shift+T",
    );
  });

  it("unparseable_shortcuts_are_dropped_and_leave_other_groups_intact", () => {
    expect(parseShortcut("N")).toBeNull();
    expect(parseShortcut("Mod+")).toBeNull();
    expect(parseShortcut("Mod+Enter")).toBeNull();
    expect(parseShortcut("Mod+Mod+N")).toBeNull();
    expect(parseShortcut("Shift+N")).toBeNull();
    // The key must be the final token; a trailing modifier names no key.
    expect(parseShortcut("Mod+N+Shift")).toBeNull();
    expect(parseShortcut("Mod+Shift+N")).toEqual({
      mod: true,
      alt: false,
      shift: true,
      key: "n",
    });
    expect(serializeShortcut(parseShortcut("Mod+Alt+K")!)).toBe("Mod+Alt+K");

    window.localStorage.setItem(
      preferencesKey,
      JSON.stringify({
        shortcuts: { newThread: "Mod+Space" },
        composerDefaults: { providerId: "codex" },
      }),
    );
    const store = createBraidStore();
    expect(store.getState().preferences.shortcuts).toBeUndefined();
    expect(store.getState().preferences.composerDefaults?.providerId).toBe(
      "codex",
    );

    store.setPreferences({
      shortcuts: { newThread: "Mod+Shift+N" },
      composerDefaults: { modelId: "gpt-5" },
    });
    expect(store.getState().preferences.shortcuts?.newThread).toBe(
      "Mod+Shift+N",
    );
    expect(store.getState().preferences.composerDefaults).toEqual({
      providerId: "codex",
      modelId: "gpt-5",
    });
    expect(rawShortcut()).toBe("Mod+Shift+N");
  });

  it("a dropped shortcut never reappears in storage", () => {
    const store = createBraidStore();
    store.setPreferences({ shortcuts: { newThread: "Mod+Shift+N" } });
    expect(rawShortcut()).toBe("Mod+Shift+N");

    window.localStorage.setItem(
      preferencesKey,
      JSON.stringify({
        shortcuts: { newThread: "Alt" },
        favoriteModels: [{ providerId: "codex", modelId: "gpt-5" }],
      }),
    );
    const reloaded = createBraidStore();
    expect(reloaded.getState().preferences.shortcuts).toBeUndefined();
    reloaded.setPreferences({ diff: { view: "split" } });
    expect(rawShortcut()).toBeUndefined();
  });
});

describe("background task projection", () => {
  const backgroundTask = (
    overrides: Partial<BackgroundTaskSummary> = {},
  ): BackgroundTaskSummary => ({
    task_id: "bg-1",
    thread_id: "t1",
    turn_id: "turn-1",
    turn_ordinal: 1,
    kind: "verification",
    source: "provider_tool",
    status: "running",
    title: "Verify · pkg",
    badge: "Verify · pkg",
    command: "pnpm test",
    cwd: "/work/braid",
    output_preview: null,
    output_blob_sha256: null,
    output_truncated: false,
    exit_code: null,
    returned_to_session: false,
    started_at: 1_000,
    finished_at: null,
    updated_at: 1_000,
    ...overrides,
  });

  const subscribeSnapshot = (threadId: string): ThreadSubscribeResult => ({
    thread: thread(threadId),
    turns: [],
    queued_turns: [],
    approvals: [],
    action_approvals: [],
    attachments: [],
    committed_seq: 0,
    hot: null,
    subagents: [],
    activities: [],
    background_tasks: [],
    replay_truncated: false,
  });

  it("thread_subscribe_snapshot_writes_background_tasks_by_thread", () => {
    const store = createBraidStore();
    const snapshot = {
      ...subscribeSnapshot("t1"),
      background_tasks: [
        backgroundTask({ task_id: "bg-1", started_at: 1_000 }),
        backgroundTask({
          task_id: "bg-2",
          kind: "cli_delegation",
          status: "completed",
          started_at: 2_000,
          finished_at: 3_000,
        }),
      ],
    };
    store.applySnapshot("hostA", "t1", snapshot);

    const tasks = hostState(store, "hostA")?.backgroundTasksByThread.t1;
    expect(tasks?.map((task) => task.task_id)).toEqual(["bg-1", "bg-2"]);
    expect(tasks?.[1]?.status).toBe("completed");

    // A snapshot without the additive field still yields an empty slice.
    const legacy = {
      ...subscribeSnapshot("t2"),
    } as Partial<ThreadSubscribeResult>;
    delete legacy.background_tasks;
    store.applySnapshot("hostA", "t2", legacy as ThreadSubscribeResult);
    expect(hostState(store, "hostA")?.backgroundTasksByThread.t2 ?? []).toEqual(
      [],
    );
  });

  it("background_task_updated_upserts_by_task_id_in_started_order", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "t1", subscribeSnapshot("t1"));

    store.applyEvent(
      "hostA",
      envelope(1, "t1", {
        type: "background_task_updated",
        task: backgroundTask({
          task_id: "bg-late",
          started_at: 2_000,
          title: "Late task",
        }),
      }),
    );
    store.applyEvent(
      "hostA",
      envelope(2, "t1", {
        type: "background_task_updated",
        task: backgroundTask({
          task_id: "bg-early",
          started_at: 1_000,
          title: "Early task",
        }),
      }),
    );
    expect(
      hostState(store, "hostA")?.backgroundTasksByThread.t1?.map(
        (task) => task.task_id,
      ),
    ).toEqual(["bg-early", "bg-late"]);

    store.applyEvent(
      "hostA",
      envelope(3, "t1", {
        type: "background_task_updated",
        task: backgroundTask({
          task_id: "bg-early",
          started_at: 1_000,
          status: "completed",
          exit_code: 0,
          title: "Early task done",
          finished_at: 4_000,
        }),
      }),
    );
    const tasks = hostState(store, "hostA")?.backgroundTasksByThread.t1;
    expect(tasks?.map((task) => task.task_id)).toEqual(["bg-early", "bg-late"]);
    expect(tasks?.[0]).toMatchObject({
      task_id: "bg-early",
      status: "completed",
      exit_code: 0,
      title: "Early task done",
    });
  });

  it("thread_deleted_removes_background_tasks_for_that_thread_only", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "t1", {
      ...subscribeSnapshot("t1"),
      background_tasks: [backgroundTask({ task_id: "bg-1", thread_id: "t1" })],
    });
    store.applySnapshot("hostA", "t2", {
      ...subscribeSnapshot("t2"),
      background_tasks: [backgroundTask({ task_id: "bg-2", thread_id: "t2" })],
    });

    store.applyEvent(
      "hostA",
      envelope(1, "t1", { type: "thread_deleted", thread_id: "t1" }),
    );

    const host = hostState(store, "hostA");
    expect(host?.backgroundTasksByThread.t1).toBeUndefined();
    expect(
      host?.backgroundTasksByThread.t2?.map((task) => task.task_id),
    ).toEqual(["bg-2"]);
  });
});

describe("batched applyEvents", () => {
  it("apply_events_folds_batch_with_single_notification_and_dedupes_seq", () => {
    const store = createBraidStore();
    let notifications = 0;
    const unsubscribe = store.subscribe(() => {
      notifications += 1;
    });

    // Empty batch never notifies subscribers.
    store.applyEvents("hostA", []);
    expect(notifications).toBe(0);

    const batch: EventEnvelope[] = [
      envelope(1, "t1", {
        type: "thread_created",
        thread: thread("t1", "p1"),
      }),
      envelope(2, "t1", {
        type: "turn_started",
        turn: turn("turn-1", "t1", 1, "running"),
      }),
      // Duplicate seq=2 must be ignored within the same batch.
      envelope(2, "t1", {
        type: "turn_updated",
        turn: turn("turn-dup", "t1", 99, "failed"),
      }),
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 1,
        text: "hel",
      }),
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 2,
        text: "lo",
      }),
      // Duplicate delta_seq=2 must be ignored.
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 2,
        text: "IGNORED",
      }),
    ];

    store.applyEvents("hostA", batch);
    expect(notifications).toBe(1);

    const host = hostState(store, "hostA");
    expect(host?.threads.map((item) => item.thread_id)).toEqual(["t1"]);
    expect(host?.turnsByThread.t1?.map((item) => item.turn_id)).toEqual([
      "turn-1",
    ]);
    expect(host?.hotByThread.t1?.text).toBe("hello");
    expect(host?.hotByThread.t1?.delta_seq).toBe(2);
    expect(host?.lastSeqByThread.t1).toBe(2);

    // Replaying already-applied envelopes triggers zero notifications.
    store.applyEvents("hostA", [batch[0], batch[1], batch[3]]);
    expect(notifications).toBe(1);

    unsubscribe();
  });

  it("apply_events_fires_unique_resyncs_in_order_after_batch_commit", () => {
    const store = createBraidStore();
    const observed: Array<{
      hostId: string;
      threadId: string;
      committedSeqT1: number | undefined;
      committedSeqT2: number | undefined;
      hotText: string | undefined;
    }> = [];
    let notifications = 0;

    const unsubState = store.subscribe(() => {
      notifications += 1;
    });
    const unsubResync = store.onResync((hostId, threadId) => {
      const host = store.getState().hosts[hostId];
      observed.push({
        hostId,
        threadId,
        committedSeqT1: host?.lastSeqByThread.t1,
        committedSeqT2: host?.lastSeqByThread.t2,
        hotText: host?.hotByThread.t1?.text,
      });
    });

    store.applyEvents("hostA", [
      envelope(1, "t1", { type: "thread_resync_required", thread_id: "t1" }),
      envelope(1, "t2", { type: "thread_resync_required", thread_id: "t2" }),
      // Second resync for t1 in the same batch must be deduplicated.
      envelope(2, "t1", { type: "thread_resync_required", thread_id: "t1" }),
      // Trailing event in the same batch must already be committed when resync fires.
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 1,
        text: "committed-before-resync",
      }),
    ]);

    expect(notifications).toBe(1);
    expect(observed).toEqual([
      {
        hostId: "hostA",
        threadId: "t1",
        committedSeqT1: 2,
        committedSeqT2: 1,
        hotText: "committed-before-resync",
      },
      {
        hostId: "hostA",
        threadId: "t2",
        committedSeqT1: 2,
        committedSeqT2: 1,
        hotText: "committed-before-resync",
      },
    ]);

    unsubResync();
    unsubState();
  });

  it("apply_events_accumulates_many_deltas_with_one_notification_and_matches_sequential", () => {
    const store = createBraidStore();
    const sequential = createBraidStore();
    let notifications = 0;
    const unsubscribe = store.subscribe(() => {
      notifications += 1;
    });
    const threadFrame = envelope(1, "t1", {
      type: "thread_created",
      thread: thread("t1"),
    });
    const started = envelope(2, "t1", {
      type: "turn_started",
      turn: turn("turn-1", "t1", 1, "running"),
    });
    const deltas: EventEnvelope[] = [];
    for (let index = 1; index <= 120; index += 1) {
      deltas.push(
        envelope(0, "t1", {
          type: "text_delta",
          thread_id: "t1",
          turn_id: "turn-1",
          delta_seq: index,
          text: `chunk-${index} `,
        }),
      );
    }
    const events = [threadFrame, started, ...deltas];
    store.applyEvents("hostA", events);
    for (const event of events) {
      sequential.applyEvent("hostA", event);
    }
    expect(notifications).toBe(1);
    const batchedHot = hostState(store, "hostA")?.hotByThread.t1;
    const sequentialHot = hostState(sequential, "hostA")?.hotByThread.t1;
    expect(batchedHot?.delta_seq).toBe(120);
    expect(batchedHot?.text).toBe(sequentialHot?.text);
    const itemShape = (items: typeof batchedHot.items) =>
      items?.map((item) => ({
        item_id: item.item_id,
        ordinal: item.ordinal,
        kind: item.kind,
        segment_id: item.segment_id,
        text: item.text,
      }));
    expect(itemShape(batchedHot?.items)).toEqual(
      itemShape(sequentialHot?.items),
    );
    expect(batchedHot?.text).toContain("chunk-1 chunk-2");
    expect(batchedHot?.text).toContain("chunk-120 ");
    unsubscribe();
  });

  it("apply_events_segment_boundary_joins_flat_text_and_opens_a_new_item", () => {
    const store = createBraidStore();
    store.applyEvents("hostA", [
      envelope(1, "t1", { type: "thread_created", thread: thread("t1") }),
      envelope(2, "t1", {
        type: "turn_started",
        turn: turn("turn-1", "t1", 1, "running"),
      }),
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 1,
        text: "first",
        segment_id: "s1",
      }),
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 2,
        text: "second",
        segment_id: "s2",
      }),
    ]);
    const hot = hostState(store, "hostA")?.hotByThread.t1;
    expect(hot?.text).toBe("first\n\nsecond");
    expect(hot?.items?.map((item) => item.text)).toEqual(["first", "second"]);
  });

  it("hot_snapshot_caps_text_and_reasoning_to_the_tail_window_and_terminal_delta_is_dropped", () => {
    const store = createBraidStore();
    const huge = "x".repeat(4 * 1024 * 1024 + 512);
    const suffix = "tail-marker";
    store.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [turn("turn-1", "t1", 1, "completed")],
      queued_turns: [],
      approvals: [],
      committed_seq: 1,
      hot: { ...hotSnapshot("turn-1", 5, huge + suffix) },
    });
    const capped = hostState(store, "hostA")?.hotByThread.t1;
    expect(capped?.text.length).toBe(64 * 1024);
    expect(capped?.text.endsWith(suffix)).toBe(true);
    expect(capped?.overflow_truncated).toBe(true);

    // A late delta for a terminal persisted turn must never rebuild the hot row.
    store.applyEvent(
      "hostA",
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 6,
        text: "late",
      }),
    );
    expect(capped?.text).not.toContain("late");
    const fresh = createBraidStore();
    fresh.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [turn("turn-1", "t1", 1, "failed")],
      queued_turns: [],
      approvals: [],
      committed_seq: 1,
      hot: null,
    });
    fresh.applyEvent(
      "hostA",
      envelope(0, "t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 1,
        text: "late",
      }),
    );
    expect(hostState(fresh, "hostA")?.hotByThread.t1).toBeUndefined();
  });

  it("optimistic helpers echo message cancel and approval and roll back cleanly", () => {
    const store = createBraidStore();
    store.applySnapshot("hostA", "t1", {
      thread: thread("t1"),
      turns: [turn("turn-1", "t1", 1, "running")],
      queued_turns: [],
      approvals: [approval("appr-1", "t1", "turn-1")],
      committed_seq: 1,
      hot: null,
    });

    const rollbackMessage = store.beginOptimisticMessage("hostA", "t1", {
      text: "hello optimistic",
      attachments: [],
    });
    let host = hostState(store, "hostA");
    expect(
      host?.turnsByThread.t1?.some(
        (item) => item.user_message.text === "hello optimistic",
      ),
    ).toBe(true);
    rollbackMessage();
    expect(
      hostState(store, "hostA")?.turnsByThread.t1?.some(
        (item) => item.user_message.text === "hello optimistic",
      ),
    ).toBe(false);

    const realTurn = turn("turn-2", "t1", 2, "running");
    store.beginOptimisticMessage("hostA", "t1", {
      text: "reconciled by host",
      attachments: [],
    });
    store.applyEvent(
      "hostA",
      envelope(2, "t1", { type: "turn_started", turn: realTurn }),
    );
    expect(
      hostState(store, "hostA")?.turnsByThread.t1?.some(
        (item) => item.user_message.text === "reconciled by host",
      ),
    ).toBe(false);

    const rollbackCancel = store.beginOptimisticCancel("hostA", "t1", "turn-1");
    host = hostState(store, "hostA");
    expect(host?.optimisticCancels?.t1?.["turn-1"]).toBe(true);
    expect(
      host?.turnsByThread.t1?.find((item) => item.turn_id === "turn-1")?.status,
    ).toBe("running");
    rollbackCancel();
    expect(hostState(store, "hostA")?.optimisticCancels?.t1).toBeUndefined();

    const rollbackApproval = store.beginOptimisticApproval(
      "hostA",
      "t1",
      "appr-1",
      { outcome: "approved", modified_input: null, answer: null },
    );
    expect(hostState(store, "hostA")?.approvalsByThread.t1?.[0]?.status).toBe(
      "approved",
    );
    rollbackApproval();
    expect(hostState(store, "hostA")?.approvalsByThread.t1?.[0]?.status).toBe(
      "pending",
    );
  });
});

describe("WP-3 paginated windows and the visited-thread cache", () => {
  function turnRange(threadId: string, from: number, to: number): Turn[] {
    const turns: Turn[] = [];
    for (let ordinal = from; ordinal <= to; ordinal += 1) {
      turns.push(turn(`turn-${ordinal}`, threadId, ordinal));
    }
    return turns;
  }

  function snapshotWithTurns(
    threadId: string,
    turns: Turn[],
    extra: Partial<ThreadSubscribeResult> = {},
  ): ThreadSubscribeResult {
    return {
      thread: thread(threadId),
      turns,
      queued_turns: [],
      approvals: [],
      action_approvals: [],
      attachments: [],
      subagents: [],
      background_tasks: [],
      activities: [],
      committed_seq: 1,
      hot: null,
      replay_truncated: false,
      turns_truncated: false,
      oldest_turn_ordinal: turns[0]?.ordinal ?? null,
      ...extra,
    };
  }

  const ordinals = (store: BraidStoreApi): number[] =>
    (hostState(store)?.turnsByThread.t1 ?? []).map((item) => item.ordinal);

  const connectFakeRpc = async (
    sockets: FakeWebSocket[],
  ): Promise<RpcClient> => {
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket: (_url, protocols) => {
        const socket = new FakeWebSocket("ws://localhost/ws/rpc", protocols);
        socket.reply = (frame) => {
          if (frame.method === "session.hello") {
            socket.deliver({
              jsonrpc: "2.0",
              id: frame.id,
              result: {
                host: hostDescriptor("hostA"),
                session_id: "s1",
              },
            });
          }
        };
        sockets.push(socket);
        queueMicrotask(() => socket.open());
        return socket;
      },
    });
    await expect(client.connect()).resolves.toMatchObject({
      host_id: "hostA",
    });
    return client;
  };

  it("rpc_client_thread_subscribe_defaults_limit_and_honours_explicit_values", async () => {
    const sockets: FakeWebSocket[] = [];
    const client = await connectFakeRpc(sockets);
    const socket = sockets[0];
    if (!socket) throw new Error("socket missing");
    const subscribeFrames = () =>
      socket.sent.filter((frame) => frame.method === "thread_subscribe");

    const defaultCall = client.subscribeThread("t1", 0);
    await flush();
    const defaultFrame = subscribeFrames().at(-1);
    expect(defaultFrame?.params).toEqual({
      thread_id: "t1",
      last_seq: 0,
      limit: DEFAULT_THREAD_SUBSCRIBE_LIMIT,
    });
    socket.deliver({
      jsonrpc: "2.0",
      id: defaultFrame?.id,
      result: { ok: true },
    });
    await expect(defaultCall).resolves.toEqual({ ok: true });

    const customCall = client.subscribeThread("t1", 4, 30);
    await flush();
    const customFrame = subscribeFrames().at(-1);
    expect(customFrame?.params).toEqual({
      thread_id: "t1",
      last_seq: 4,
      limit: 30,
    });
    socket.deliver({
      jsonrpc: "2.0",
      id: customFrame?.id,
      result: { ok: true },
    });
    await customCall;

    const fullCall = client.subscribeThread("t1", 9, null);
    await flush();
    const fullFrame = subscribeFrames().at(-1);
    expect(fullFrame?.params).toEqual({ thread_id: "t1", last_seq: 9 });
    expect(fullFrame?.params).not.toHaveProperty("limit");
    socket.deliver({
      jsonrpc: "2.0",
      id: fullFrame?.id,
      result: { ok: true },
    });
    await fullCall;
  });

  it("http_client_list_turns_pages_with_before_ordinal_and_limit", async () => {
    const page = turnRange("t1", 41, 42);
    const paged = captureHttp({ turns: page });
    await expect(
      paged.client.listTurns("t1", { before_ordinal: 81, limit: 80 }),
    ).resolves.toEqual(page);
    expect(paged.calls[0]?.url).toBe(
      "https://host.example/api/threads/t1/turns?before_ordinal=81&limit=80",
    );
    expect(paged.calls[0]?.init.method).toBe("GET");

    const full = captureHttp({ turns: page });
    await expect(full.client.listTurns("t1")).resolves.toEqual(page);
    expect(full.calls[0]?.url).toBe(
      "https://host.example/api/threads/t1/turns",
    );
  });

  it("snapshot_tracks_truncated_window_and_loads_older_pages", async () => {
    const store = createBraidStore();
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 21, 120), {
        turns_truncated: true,
        oldest_turn_ordinal: 21,
      }),
    );
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(true);
    expect(ordinals(store)[0]).toBe(21);
    expect(ordinals(store).at(-1)).toBe(120);

    const fetchPage = vi.fn(
      async (query: { before_ordinal: number; limit: number }) => {
        expect(query).toEqual({
          before_ordinal: 21,
          limit: OLDER_TURNS_PAGE_SIZE,
        });
        return turnRange("t1", 1, 20);
      },
    );
    await store.loadOlderTurns("hostA", "t1", fetchPage);
    expect(fetchPage).toHaveBeenCalledTimes(1);
    expect(ordinals(store)).toEqual(
      Array.from({ length: 120 }, (_, index) => index + 1),
    );
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(false);
  });

  it("load_older_turns_dedupes_in_flight_and_stops_at_full_history", async () => {
    const store = createBraidStore();
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 81, 160), {
        turns_truncated: true,
        oldest_turn_ordinal: 81,
      }),
    );
    let resolvePage: ((turns: Turn[]) => void) | undefined;
    const fetchPage = vi.fn(
      () =>
        new Promise<Turn[]>((resolve) => {
          resolvePage = resolve;
        }),
    );
    const first = store.loadOlderTurns("hostA", "t1", fetchPage);
    const second = store.loadOlderTurns("hostA", "t1", fetchPage);
    expect(fetchPage).toHaveBeenCalledTimes(1);
    expect(fetchPage).toHaveBeenCalledWith({
      before_ordinal: 81,
      limit: OLDER_TURNS_PAGE_SIZE,
    });
    resolvePage?.(turnRange("t1", 1, 80));
    await Promise.all([first, second]);
    expect(ordinals(store)).toEqual(
      Array.from({ length: 160 }, (_, index) => index + 1),
    );
    // A full page leaves another page possible; the empty next page ends it.
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(true);
    const empty = vi.fn(async () => [] as Turn[]);
    await store.loadOlderTurns("hostA", "t1", empty);
    expect(empty).toHaveBeenCalledWith({
      before_ordinal: 1,
      limit: OLDER_TURNS_PAGE_SIZE,
    });
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(false);
    await store.loadOlderTurns("hostA", "t1", empty);
    expect(empty).toHaveBeenCalledTimes(1);
  });

  it("reduced_snapshot_preserves_loaded_older_pages_until_reset", async () => {
    const store = createBraidStore();
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 21, 120), {
        turns_truncated: true,
        oldest_turn_ordinal: 21,
      }),
    );
    await store.loadOlderTurns("hostA", "t1", async () =>
      turnRange("t1", 1, 20),
    );
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(false);

    // A background repair whose window shifted forward keeps the older pages
    // and the turn that just left the window.
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 22, 121), {
        turns_truncated: true,
        oldest_turn_ordinal: 22,
        committed_seq: 5,
      }),
    );
    expect(ordinals(store)).toEqual(
      Array.from({ length: 121 }, (_, index) => index + 1),
    );
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(false);

    // A replay-truncated snapshot is an authoritative reset: older pages go.
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 100, 140), {
        turns_truncated: true,
        oldest_turn_ordinal: 100,
        replay_truncated: true,
        committed_seq: 9,
      }),
    );
    expect(ordinals(store)[0]).toBe(100);
    expect(ordinals(store).at(-1)).toBe(140);
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(true);

    // An explicit reset rebuilds the window the same way.
    store.applySnapshot(
      "hostA",
      "t1",
      snapshotWithTurns("t1", turnRange("t1", 110, 150), {
        turns_truncated: true,
        oldest_turn_ordinal: 110,
        committed_seq: 10,
      }),
      { reset: true },
    );
    expect(ordinals(store)[0]).toBe(110);
    expect(ordinals(store).at(-1)).toBe(150);
    expect(hostState(store)?.hasOlderTurnsByThread.t1).toBe(true);
  });

  it("recent_thread_cache_is_lru_and_evicts_older_slices", () => {
    const store = createBraidStore();
    const total = RECENT_THREAD_CACHE_LIMIT + 2;
    for (let index = 0; index < total; index += 1) {
      const id = `t${index}`;
      store.applySnapshot(
        "hostA",
        id,
        snapshotWithTurns(id, [turn(`turn-${id}`, id, 1)]),
      );
    }
    const host = () => hostState(store);
    expect(host()?.recentThreadIds).toEqual(
      Array.from(
        { length: RECENT_THREAD_CACHE_LIMIT },
        (_, index) => `t${index + 2}`,
      ),
    );
    expect(host()?.turnsByThread.t0).toBeUndefined();
    expect(host()?.turnsByThread.t1).toBeUndefined();
    expect(host()?.turnsByThread.t2?.map((item) => item.turn_id)).toEqual([
      "turn-t2",
    ]);
    // The thread row survives its cached-slice eviction.
    expect(host()?.threads.map((item) => item.thread_id)).toContain("t0");

    const cached = host()?.turnsByThread.t2;
    store.touchThread("hostA", "t2");
    expect(host()?.recentThreadIds.at(-1)).toBe("t2");
    store.applySnapshot(
      "hostA",
      "t-extra",
      snapshotWithTurns("t-extra", [turn("turn-extra", "t-extra", 1)]),
    );
    expect(host()?.turnsByThread.t2).toBe(cached);
    expect(host()?.turnsByThread.t3).toBeUndefined();
  });

  it("recent_thread_cache_eviction_clears_subagent_history_complete_markers", () => {
    const store = createBraidStore();
    store.applySnapshot(
      "hostA",
      "t0",
      snapshotWithTurns("t0", [turn("turn-t0", "t0", 1)], {
        subagents: [subagentSummary({ subagent_id: "sa-t0", thread_id: "t0" })],
      }),
    );
    applySubagentHistory(store, "hostA", "t0", {
      run: subagentRun({
        subagent_id: "sa-t0",
        thread_id: "t0",
        item_count: 1,
        last_sequence: 1,
      }),
      items: [subagentItem(1)],
    });
    expect(asSubagentHost(store, "hostA").subagentHistoryCompleteByRun).toEqual(
      { "sa-t0": true },
    );

    for (let index = 1; index <= RECENT_THREAD_CACHE_LIMIT; index += 1) {
      const id = `t${index}`;
      store.applySnapshot(
        "hostA",
        id,
        snapshotWithTurns(id, [turn(`turn-${id}`, id, 1)]),
      );
    }
    const host = asSubagentHost(store, "hostA");
    expect(host.subagentRunsByThread?.t0).toBeUndefined();
    expect(host.subagentHistoryCompleteByRun).toEqual({});
  });
});

describe("diff page walker", () => {
  function page(
    overrides: Partial<PaginatedDiffResponse> = {},
  ): PaginatedDiffResponse {
    return {
      files: [],
      patches: [],
      has_more: false,
      next_cursor: null,
      ...overrides,
    };
  }

  // REQ-007/AC-019: a host that answers the whole diff is read in one request
  // and receives no cursor or limit the caller never asked for.
  it("iterates_a_whole_diff_in_one_request", async () => {
    const getDiff = vi.fn(async () =>
      page({
        files: [{ path: "src/a.ts", additions: 2, deletions: 1 }],
        patches: [{ path: "src/a.ts", patch: "@@" }],
        total_files: 1,
      }),
    );
    const seen: PaginatedDiffResponse[] = [];
    for await (const response of iterateDiffPages(getDiff, "p1", {
      workspace_id: "ws1",
    })) {
      seen.push(response);
    }

    expect(seen).toHaveLength(1);
    expect(getDiff).toHaveBeenCalledTimes(1);
    expect(getDiff).toHaveBeenCalledWith("p1", { workspace_id: "ws1" });
  });

  // An older host pages; the walker follows every cursor in order and stops at
  // the bound instead of trusting a host that always claims more.
  it("iterates_follows_cursors_up_to_the_page_bound", async () => {
    const getDiff = vi.fn(
      async (_projectId: string, params?: DiffQueryParams) =>
        page({
          files: [
            {
              path: `f${params?.cursor ?? "0"}.ts`,
              additions: 1,
              deletions: 0,
            },
          ],
          has_more: true,
          next_cursor: String(Number(params?.cursor ?? 0) + 1),
        }),
    );

    const cursors: (string | undefined)[] = [];
    const responses: PaginatedDiffResponse[] = [];
    for await (const response of iterateDiffPages(
      getDiff,
      "p1",
      { workspace_id: "ws1" },
      { limit: 2, include_patches: false, maxPages: 3 },
    )) {
      responses.push(response);
      cursors.push(
        getDiff.mock.calls[getDiff.mock.calls.length - 1]?.[1]?.cursor,
      );
    }

    expect(responses).toHaveLength(3);
    expect(getDiff).toHaveBeenCalledTimes(3);
    expect(cursors).toEqual([undefined, "1", "2"]);
    expect(getDiff).toHaveBeenCalledWith("p1", {
      workspace_id: "ws1",
      limit: 2,
      include_patches: false,
    });
  });

  it("iterates_abandons_an_aborted_walk", async () => {
    const getDiff = vi.fn(async () => page());
    const controller = new AbortController();
    controller.abort();

    const seen: PaginatedDiffResponse[] = [];
    for await (const response of iterateDiffPages(
      getDiff,
      "p1",
      {},
      { signal: controller.signal },
    )) {
      seen.push(response);
    }

    expect(seen).toEqual([]);
    expect(getDiff).not.toHaveBeenCalled();
  });

  // A paged host that repeats a path must not duplicate a review row.
  it("collect_merges_pages_by_path_in_arrival_order", async () => {
    const getDiff = vi
      .fn()
      .mockResolvedValueOnce(
        page({
          files: [
            { path: "a.ts", additions: 1, deletions: 0 },
            { path: "b.ts", additions: 2, deletions: 1 },
          ],
          patches: [{ path: "a.ts", patch: "@@ a" }],
          has_more: true,
          next_cursor: "2",
          total_files: 3,
          total_additions: 4,
          total_deletions: 2,
        }),
      )
      .mockResolvedValueOnce(
        page({
          files: [
            { path: "b.ts", additions: 2, deletions: 1 },
            { path: "c.ts", additions: 1, deletions: 1 },
          ],
          patches: [
            { path: "b.ts", patch: "@@ b" },
            { path: "c.ts", patch: "@@ c" },
          ],
        }),
      );

    const collected = await collectAllDiffPages(getDiff, "p1", {
      workspace_id: "ws1",
    });

    expect(collected.files.map((file) => file.path)).toEqual([
      "a.ts",
      "b.ts",
      "c.ts",
    ]);
    expect(collected.patches.map((patch) => patch.path)).toEqual([
      "a.ts",
      "b.ts",
      "c.ts",
    ]);
    expect(collected.totalFiles).toBe(3);
    expect(collected.totalAdditions).toBe(4);
    expect(collected.totalDeletions).toBe(2);
    expect(collected.pages).toBe(2);
    expect(collected.truncated).toBe(false);
    expect(getDiff).toHaveBeenCalledTimes(2);
  });

  it("collect_reports_a_walk_stopped_by_the_page_bound", async () => {
    const getDiff = vi.fn(async () =>
      page({
        files: [{ path: "a.ts", additions: 1, deletions: 0 }],
        has_more: true,
        next_cursor: "1",
      }),
    );

    const collected = await collectAllDiffPages(
      getDiff,
      "p1",
      { workspace_id: "ws1" },
      { maxPages: 2 },
    );

    expect(collected.pages).toBe(2);
    expect(collected.truncated).toBe(true);
    expect(collected.files.map((file) => file.path)).toEqual(["a.ts"]);
    expect(getDiff).toHaveBeenCalledTimes(2);
  });
});

describe("attention stream", () => {
  const approvalEvent = (approvalId: string): ServerEvent => ({
    type: "approval_requested",
    approval: approval(approvalId, "t1", "turn-1"),
  });

  it("dedupes_by_host_id_and_hook_event_id_across_duplicate_frames_and_replay", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    let notifications = 0;
    const offAttention = store.onAttention((event) => seen.push(event));
    const offState = store.subscribe(() => {
      notifications += 1;
    });
    const live = envelope(
      4,
      "thread:t1",
      approvalEvent("a-1"),
      "approval.waiting:a-1:pending",
    );
    const globalCopy = envelope(
      4,
      "host:hostA",
      approvalEvent("a-1"),
      "approval.waiting:a-1:pending",
    );

    store.applyEvents("hostA", [live, globalCopy]);
    expect(notifications).toBe(1);
    expect(seen).toHaveLength(1);
    expect(seen[0]).toMatchObject({
      hostId: "hostA",
      hookEventId: "approval.waiting:a-1:pending",
      kind: "approval.waiting",
      threadId: "t1",
      turnId: "turn-1",
    });
    expect(store.getState().attention.events).toHaveLength(1);

    // A reconnect replay of the same committed frame must stay one event.
    store.applyEvents("hostA", [live]);
    expect(seen).toHaveLength(1);
    expect(store.getState().attention.events).toHaveLength(1);

    offAttention();
    offState();
  });

  it("keeps_different_hosts_with_the_same_event_id_apart", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));
    const frame = envelope(
      4,
      "thread:t1",
      approvalEvent("a-1"),
      "approval.waiting:a-1:pending",
    );

    store.applyEvents("hostA", [frame]);
    store.applyEvents("hostB", [frame]);

    expect(seen).toHaveLength(2);
    expect(seen.map((event) => `${event.hostId}:${event.hookEventId}`)).toEqual(
      [
        "hostA:approval.waiting:a-1:pending",
        "hostB:approval.waiting:a-1:pending",
      ],
    );
    off();
  });

  it("synthesizes_a_stable_key_for_legacy_frames_without_hook_event_id", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));

    // Old peers omit the field; the thread and global copies still share one payload key.
    store.applyEvents("hostA", [
      envelope(4, "thread:t1", approvalEvent("a-legacy")),
      envelope(4, "host:hostA", approvalEvent("a-legacy")),
      envelope(5, "thread:t1", {
        type: "auth_required",
        thread_id: "t1",
        provider: "codex",
        message: "expired",
      }),
      envelope(5, "host:hostA", {
        type: "auth_required",
        thread_id: "t1",
        provider: "codex",
        message: "expired",
      }),
    ]);

    expect(seen).toHaveLength(2);
    expect(seen[0]).toMatchObject({
      hostId: "hostA",
      hookEventId: "approval.waiting:a-legacy:pending",
      kind: "approval.waiting",
    });
    expect(seen[1]).toMatchObject({
      hostId: "hostA",
      hookEventId: "auth.required:t1:codex:5",
      kind: "auth.required",
    });
    off();
  });

  it("derives_browser_approval_and_agent_team_guardrail_attention_events", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));

    store.applyEvents("hostA", [
      envelope(0, "browser", {
        type: "browser_approval_requested",
        approval: {
          approval_id: "ba-1",
          session_id: "s-1",
          thread_id: "t1",
          turn_id: "turn-1",
          action_kind: "upload_file",
          target_origin: "https://example.test",
          payload_summary: {},
          status: "pending",
          decided_by: null,
          created_at: 1,
          decided_at: null,
        },
      }),
      envelope(7, "thread:t1", {
        type: "agent_team_guardrail_blocked",
        worker_id: "w-1",
        reason: "policy",
        detail: "blocked write",
      }),
    ]);

    expect(seen.map((event) => event.kind)).toEqual([
      "browser_approval.waiting",
      "agent_team.guardrail_blocked",
    ]);
    expect(seen[0]).toMatchObject({
      hookEventId: "browser_approval.waiting:s-1:ba-1:pending",
      threadId: "t1",
      turnId: "turn-1",
    });
    expect(seen[1]).toMatchObject({
      hookEventId: "agent_team.guardrail_blocked:w-1:policy:7",
      data: { worker_id: "w-1", reason: "policy", detail: "blocked write" },
    });
    off();
  });

  it("links_agent_team_worker_approvals_in_attention_events", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));
    store.applyEvents("hostA", [
      envelope(8, "thread:t1", {
        type: "approval_requested",
        approval: {
          ...approval("ap-worker", "t1", "turn-1"),
          agent_team_worker_id: "w-1",
        },
      }),
    ]);
    expect(seen).toHaveLength(1);
    expect(seen[0]).toMatchObject({
      kind: "approval.waiting",
      data: { approval_id: "ap-worker", agent_team_worker_id: "w-1" },
    });
    off();
  });

  it("dedupes_background_task_progress_and_emits_one_start_one_finish", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));
    const task = (status: BackgroundTaskSummary["status"], updatedAt: number) =>
      ({
        task_id: "task-1",
        thread_id: "t1",
        turn_id: "turn-1",
        status,
        title: "Long task",
        updated_at: updatedAt,
      }) as BackgroundTaskSummary;

    store.applyEvents("hostA", [
      envelope(
        1,
        "thread:t1",
        { type: "background_task_updated", task: task("running", 10) },
        "background_task.started:task-1",
      ),
      envelope(
        2,
        "thread:t1",
        { type: "background_task_updated", task: task("running", 20) },
        "background_task.started:task-1",
      ),
      envelope(
        3,
        "thread:t1",
        { type: "background_task_updated", task: task("failed", 30) },
        "background_task.finished:task-1:failed",
      ),
    ]);

    expect(seen.map((event) => event.kind)).toEqual([
      "background_task.started",
      "background_task.finished",
    ]);
    expect(seen[0]?.hookEventId).toBe("background_task.started:task-1");
    expect(seen[1]).toMatchObject({
      hookEventId: "background_task.finished:task-1:failed",
      data: { status: "failed" },
    });

    // Legacy frames without the field still collapse repeated running progress.
    const legacyStore = createBraidStore();
    const legacy: AttentionEvent[] = [];
    const offLegacy = legacyStore.onAttention((event) => legacy.push(event));
    legacyStore.applyEvents("hostA", [
      envelope(4, "thread:t1", {
        type: "background_task_updated",
        task: task("running", 40),
      }),
      envelope(5, "thread:t1", {
        type: "background_task_updated",
        task: task("running", 50),
      }),
    ]);
    expect(legacy).toHaveLength(1);
    expect(legacy[0]?.hookEventId).toBe("background_task.started:task-1");
    off();
    offLegacy();
  });

  it("ignores_streaming_and_non_notifiable_events", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));

    store.applyEvents("hostA", [
      envelope(0, "thread:t1", {
        type: "text_delta",
        thread_id: "t1",
        turn_id: "turn-1",
        delta_seq: 1,
        text: "stream",
      }),
      envelope(0, "thread:t1", {
        type: "tool_progress",
        thread_id: "t1",
        turn_id: "turn-1",
        progress: {
          tool_call_id: "tool-1",
          name: "bash",
          status: "running",
          output_preview: null,
          blob_sha256: null,
          input: null,
          title: null,
          category: null,
          metadata: null,
          started_at: null,
          finished_at: null,
        },
      }),
      envelope(6, "thread:t1", {
        type: "turn_updated",
        turn: turn("turn-1", "t1", 1, "running"),
      }),
      envelope(0, "browser", {
        type: "browser_agent_cursor",
        session_id: "s-1",
        x: 1,
        y: 2,
        timestamp_ms: 3,
      }),
    ]);

    expect(seen).toEqual([]);
    expect(store.getState().attention.events).toEqual([]);
    off();
  });

  it("bounds_retained_events_and_deduplication_keys", () => {
    const store = createBraidStore();
    let delivered = 0;
    const off = store.onAttention(() => {
      delivered += 1;
    });
    const first = envelope(
      0,
      "thread:t1",
      approvalEvent("a-bounded-0"),
      "approval.waiting:a-bounded-0:pending",
    );
    const batch: EventEnvelope[] = [first];
    for (let index = 1; index <= MAX_ATTENTION_KEYS; index += 1) {
      batch.push(
        envelope(
          0,
          "thread:t1",
          approvalEvent(`a-bounded-${index}`),
          `approval.waiting:a-bounded-${index}:pending`,
        ),
      );
    }
    store.applyEvents("hostA", batch);
    expect(delivered).toBe(MAX_ATTENTION_KEYS + 1);
    expect(store.getState().attention.events).toHaveLength(
      MAX_ATTENTION_EVENTS,
    );

    // The oldest key is evicted once the key budget overflows, so only that key is accepted again.
    store.applyEvents("hostA", [first]);
    expect(delivered).toBe(MAX_ATTENTION_KEYS + 2);
    expect(store.getState().attention.events).toHaveLength(
      MAX_ATTENTION_EVENTS,
    );
    off();
  });

  it("on_attention_unsubscribe_stops_delivery", () => {
    const store = createBraidStore();
    const seen: AttentionEvent[] = [];
    const off = store.onAttention((event) => seen.push(event));
    store.applyEvent(
      "hostA",
      envelope(
        1,
        "thread:t1",
        approvalEvent("a-unsub"),
        "approval.waiting:a-unsub:pending",
      ),
    );
    expect(seen).toHaveLength(1);
    off();
    store.applyEvent(
      "hostA",
      envelope(
        2,
        "thread:t1",
        approvalEvent("a-unsub-2"),
        "approval.waiting:a-unsub-2:pending",
      ),
    );
    expect(seen).toHaveLength(1);
    expect(store.getState().attention.events).toHaveLength(2);
  });

  it("rpc_client_preserves_hook_event_id_and_tolerates_legacy_frames", async () => {
    const capture: SocketCapture = { frames: [] };
    const makeSocket = helloFactory(
      { host: hostDescriptor("hostA"), session_id: "session-1" },
      capture,
    );
    const client = new RpcClient({
      hostId: "hostA",
      url: "ws://localhost/ws/rpc",
      makeSocket,
    });
    await client.connect();
    const frames: Array<{
      seq: number;
      hook_event_id?: string | null;
      event: ServerEvent;
    }> = [];
    client.onEvent((frame) => frames.push(frame));
    capture.socket?.onmessage?.(
      JSON.stringify({
        jsonrpc: "2.0",
        method: "braid.event",
        seq: 3,
        stream_id: "host:hostA",
        event: {
          type: "auth_required",
          thread_id: "t1",
          provider: "codex",
          message: "expired",
        },
        hook_event_id: "auth.required:t1:codex",
      }),
    );
    capture.socket?.onmessage?.(
      JSON.stringify({
        jsonrpc: "2.0",
        method: "braid.event",
        seq: 4,
        stream_id: "thread:t1",
        event: {
          type: "auth_required",
          thread_id: "t1",
          provider: "codex",
          message: "expired",
        },
      }),
    );
    expect(frames).toHaveLength(2);
    expect(frames[0]?.hook_event_id).toBe("auth.required:t1:codex");
    expect(frames[1]).not.toHaveProperty("hook_event_id");
    expect(frames[1]?.seq).toBe(4);
  });
});
