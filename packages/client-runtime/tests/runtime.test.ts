/** @vitest-environment jsdom */

import type {
  Activity,
  Approval,
  EventEnvelope,
  HostDescriptor,
  Project,
  ServerEvent,
  Thread,
  ThreadSubscribeResult,
  ToolCallProgress,
  Turn,
  TurnHotSnapshot,
  TurnStatus,
} from "@braid/protocol-ts";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HttpClient } from "../src/http-client";
import { projectKeys, threadKeys, turnKeys } from "../src/queries";
import {
  RpcClient,
  type RpcClientOptions,
  type RpcSocket,
} from "../src/rpc-client";
import { createBraidStore, type BraidStoreApi } from "../src/store";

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

function hostDescriptor(hostId: string, minCompatible = 1): HostDescriptor {
  return {
    host_id: hostId,
    display_name: hostId,
    kind: "remote_headless",
    os: "linux",
    arch: "x86_64",
    server_version: "0.1.0",
    protocol_version: 1,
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
): EventEnvelope {
  return { seq, stream_id: streamId, event };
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

  it("follow_up_behavior_defaults_to_steer_and_toggles", () => {
    const first = createBraidStore();
    first.setHostDescriptor("hostA", hostDescriptor("hostA"));
    expect(readBehavior(first)).toBe("steer");

    first.setFollowUpBehavior("queue");
    expect(readBehavior(first)).toBe("queue");

    const second = createBraidStore();
    second.setHostDescriptor("hostA", hostDescriptor("hostA"));
    expect(readBehavior(second)).toBe("queue");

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
      protocol_version: 1,
      min_compatible_protocol: 1,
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
        { host: hostDescriptor("hostB", 2), session_id: "session-2" },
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
        host: hostDescriptor("host-new", 2),
      },
      {
        label: "host speaks an older protocol",
        host: { ...hostDescriptor("host-old"), protocol_version: 0 },
      },
    ];
    for (const { label, host } of incompatible) {
      const capture: SocketCapture = { frames: [] };
      const client = new RpcClient({
        hostId: host.host_id,
        url: "ws://localhost/ws/rpc",
        makeSocket: helloFactory(
          { host, session_id: "session-1" },
          capture,
        ),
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
    expect(
      hostState(live)?.threads.map((t) => t.thread_id) ?? [],
    ).toContain("t-live");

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

  it("store_reduces_tool_progress_activity_and_checkpoint", () => {
    const store = createBraidStore();
    const running: ToolCallProgress = {
      tool_call_id: "call-1",
      name: "bash",
      status: "running",
      output_preview: null,
      blob_sha256: null,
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

    const completed: ToolCallProgress = { ...running, status: "completed" };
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

  it("store_writes_only_preferences_and_no_auth_tokens", async () => {
    const store = createBraidStore();
    expect(readBehavior(store)).toBe("steer");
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
});
