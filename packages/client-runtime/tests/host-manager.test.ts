/** @vitest-environment jsdom */

import type {
  ActionApproval,
  Approval,
  HostDescriptor,
  HostKind,
  RemoteHostSummary,
  ServerEvent,
  Thread,
  ThreadStatus,
} from "@braid/protocol-ts";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { HostManager, type HostManagerOptions } from "../src/host-manager";
import type { FetchLike, MakeSocket } from "../src/index";

type SentFrame = {
  jsonrpc: string;
  id?: number | string;
  method: string;
  params?: Record<string, unknown>;
};

type SocketConfig = {
  hostId: string;
  descriptor: HostDescriptor;
  globalResult: unknown;
};

function descriptor(
  hostId: string,
  kind: HostKind,
  minCompatible = 1,
): HostDescriptor {
  return {
    host_id: hostId,
    display_name: hostId,
    kind,
    os: "linux",
    arch: "x86_64",
    server_version: "0.1.0",
    protocol_version: 1,
    min_compatible_protocol: minCompatible,
    available_providers: [],
    capabilities: {
      supports_pty: true,
      supports_steering: true,
      supports_queued_messages: true,
      supports_paginated_diff: false,
      supports_attachments: false,
      max_attachment_bytes: 0,
      supports_sdk_bridge: false,
      supports_remote_fs: true,
      supports_diagnostics: false,
      supports_pr_sync: false,
      supports_handoff: true,
    },
  };
}

function remoteSummary(hostId: string): RemoteHostSummary {
  return {
    host_id: hostId,
    display_name: hostId,
    base_url: `https://${hostId}.example`,
    ws_url: `wss://${hostId}.example/ws/rpc`,
    token_id: `token-${hostId}`,
    enabled: true,
    created_at: 1,
    updated_at: 1,
  };
}

function pendingApproval(id: string, threadId: string): Approval {
  return {
    approval_id: id,
    thread_id: threadId,
    turn_id: `turn-${id}`,
    kind: "tool_approval",
    status: "pending",
    request: { tool_name: "bash", command: "ls", payload: null },
    decision: null,
    resolved_by_client: null,
    created_at: 1,
    resolved_at: null,
  };
}

function emptySnapshot(): unknown {
  return {
    pending_approvals: [],
    pending_action_approvals: [] as ActionApproval[],
    auth_required_threads: [],
  };
}

function jsonResponse(status: number, body: unknown): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    headers: { get: () => null },
    json: async () => body,
  } as unknown as Response;
}

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

/** Socket fake: hello, global.subscribe and ping replies are deterministic. */
class FakeRpcSocket {
  readyState = 1;
  onopen?: () => void;
  onmessage?: (frame: unknown) => void;
  onclose?: () => void;
  onerror?: () => void;
  readonly sent: SentFrame[] = [];

  constructor(
    readonly url: string,
    readonly protocols: string[],
    private readonly config: SocketConfig,
  ) {}

  send(data: string): void {
    const frame = JSON.parse(data) as SentFrame;
    this.sent.push(frame);
    if (frame.method === "session.hello") {
      queueMicrotask(() =>
        this.reply(frame.id, {
          host: this.config.descriptor,
          session_id: `session-${this.config.hostId}`,
        }),
      );
      return;
    }
    if (frame.method === "global_subscribe") {
      queueMicrotask(() => this.reply(frame.id, this.config.globalResult));
      return;
    }
    if (frame.method === "session_ping") {
      queueMicrotask(() => this.reply(frame.id, { server_time: 1 }));
    }
  }

  reply(id: number | string | undefined, result: unknown): void {
    this.onmessage?.(JSON.stringify({ jsonrpc: "2.0", id, result }));
  }

  deliverEvent(seq: number, streamId: string, event: ServerEvent): void {
    this.onmessage?.(
      JSON.stringify({
        jsonrpc: "2.0",
        method: "braid.event",
        seq,
        stream_id: streamId,
        event,
      }),
    );
  }

  open(): void {
    this.onopen?.();
  }

  /** Simulates an unexpected host-side disconnect and starts reconnection. */
  drop(): void {
    this.readyState = 3;
    this.onclose?.();
  }

  /** Invoked by the client itself; must not re-enter onclose. */
  close(): void {
    this.readyState = 3;
  }
}

type HarnessOptions = {
  platformMode: "web" | "desktop";
  hello?: Record<string, { minCompatible?: number; protocolVersion?: number }>;
  globalsByHost?: Record<string, unknown>;
  pingIntervalMs?: number;
};

function createHarness(options: HarnessOptions) {
  const fetchCalls: Array<{ url: string; method: string }> = [];
  const sockets: FakeRpcSocket[] = [];
  const descriptors: Record<string, HostDescriptor> = {
    local: descriptor("local", "local_embedded"),
    "remote-1": descriptor("remote-1", "remote_headless"),
    "remote-2": descriptor("remote-2", "remote_headless"),
  };
  for (const [hostId, skew] of Object.entries(options.hello ?? {})) {
    descriptors[hostId] = {
      ...descriptors[hostId],
      protocol_version: skew.protocolVersion ?? 1,
      min_compatible_protocol: skew.minCompatible ?? 1,
    };
  }
  const hostIdOf = (url: string): string =>
    Object.keys(descriptors).find((id) => url.includes(id)) ?? "local";

  const fetchImpl: FetchLike = async (url, init) => {
    const method = init?.method ?? "GET";
    fetchCalls.push({ url, method });
    let path = url;
    try {
      path = new URL(url).pathname;
    } catch {
      // Keep the raw url for non-absolute test endpoints.
    }
    if (path === "/api/hosts") {
      return jsonResponse(200, {
        hosts: [remoteSummary("remote-1"), remoteSummary("remote-2")],
      });
    }
    const credentials = /\/api\/hosts\/([^/]+)\/credentials$/.exec(path);
    if (credentials) {
      return jsonResponse(200, { token: `token-${credentials[1]}` });
    }
    return jsonResponse(200, {});
  };

  const makeSocket: MakeSocket = (url, protocols) => {
    const hostId = hostIdOf(url);
    const socket = new FakeRpcSocket(url, protocols, {
      hostId,
      descriptor: descriptors[hostId],
      globalResult: options.globalsByHost?.[hostId] ?? emptySnapshot(),
    });
    sockets.push(socket);
    queueMicrotask(() => socket.open());
    return socket;
  };

  const local: HostManagerOptions["local"] = {
    hostId: "local",
    httpUrl: "https://local.test",
    wsUrl: "ws://local.test/ws/rpc",
  };
  if (options.platformMode === "desktop") {
    local.token = "local-token";
  }
  const managerOptions: HostManagerOptions = {
    platformMode: options.platformMode,
    local,
    fetchImpl,
    makeSocket,
  };
  if (options.pingIntervalMs !== undefined) {
    managerOptions.pingIntervalMs = options.pingIntervalMs;
  }
  const manager = new HostManager(managerOptions);

  return {
    manager,
    fetchCalls,
    sockets,
    socketFor: (hostId: string) =>
      sockets.find((socket) => hostIdOf(socket.url) === hostId),
    start: () => manager.start(),
  };
}

beforeEach(() => {
  window.localStorage.clear();
  vi.useRealTimers();
});

describe("HostManager connection pool", () => {
  it("desktop_start_connects_three_hosts_with_isolated_clients_and_selectable_active_host", async () => {
    const h = createHarness({ platformMode: "desktop" });
    await h.start();

    expect(
      h.manager
        .hosts()
        .map((host) => host.hostId)
        .sort(),
    ).toEqual(["local", "remote-1", "remote-2"]);
    expect(h.manager.hosts().every((host) => host.status === "connected")).toBe(
      true,
    );
    expect(new Set(h.manager.hosts().map((host) => host.http)).size).toBe(3);
    expect(new Set(h.manager.hosts().map((host) => host.rpc)).size).toBe(3);
    expect(h.manager.activeHostId).toBe("local");

    expect(
      h.fetchCalls.filter((call) => call.url.endsWith("/api/hosts")),
    ).toHaveLength(1);
    for (const hostId of ["remote-1", "remote-2"]) {
      expect(
        h.fetchCalls.some((call) =>
          call.url.includes(`/api/hosts/${hostId}/credentials`),
        ),
      ).toBe(true);
    }

    h.manager.select("remote-1");
    expect(h.manager.activeHostId).toBe("remote-1");
    expect(h.manager.get("remote-1")?.rpc).toBe(h.manager.rpc("remote-1"));
    expect(h.manager.get("remote-2")?.http).toBe(h.manager.http("remote-2"));
  });

  it("single_host_disconnect_stays_isolated_and_reconnects_with_descriptor", async () => {
    vi.useFakeTimers();
    try {
      const h = createHarness({ platformMode: "desktop" });
      await h.start();
      const updates = vi.fn();
      h.manager.onUpdate(updates);
      const remote2 = h.socketFor("remote-2");
      expect(remote2).toBeDefined();
      const before = h.sockets.length;

      remote2?.drop();
      await flush();
      expect(h.manager.get("remote-2")?.status).toBe("reconnecting");
      expect(h.manager.get("local")?.status).toBe("connected");
      expect(h.manager.get("remote-1")?.status).toBe("connected");
      const firedBefore = updates.mock.calls.length;

      await vi.advanceTimersByTimeAsync(5_000);
      expect(h.sockets.length).toBeGreaterThan(before);
      expect(h.manager.get("remote-2")?.status).toBe("connected");
      expect(h.manager.get("remote-2")?.descriptor?.host_id).toBe("remote-2");
      expect(updates.mock.calls.length).toBeGreaterThan(firedBefore);
    } finally {
      vi.useRealTimers();
    }
  });

  it("version_skew_stops_reconnect_for_that_host_only", async () => {
    vi.useFakeTimers();
    try {
      const h = createHarness({
        platformMode: "desktop",
        hello: { "remote-1": { minCompatible: 2 } },
      });
      await h.start().catch(() => undefined);
      expect(h.manager.get("remote-1")?.status).toBe("incompatible");
      expect(h.manager.get("local")?.status).toBe("connected");
      expect(h.manager.get("remote-2")?.status).toBe("connected");
      const socketsBefore = h.sockets.length;

      await vi.advanceTimersByTimeAsync(30_000);
      expect(h.sockets.length).toBe(socketsBefore);
      expect(h.manager.get("remote-1")?.status).toBe("incompatible");
    } finally {
      vi.useRealTimers();
    }
  });

  it("aggregates_pending_approvals_across_hosts_and_names_their_host", async () => {
    const fromRemote2 = pendingApproval("ap-2", "t2");
    const h = createHarness({
      platformMode: "desktop",
      globalsByHost: {
        "remote-2": {
          pending_approvals: [fromRemote2],
          pending_action_approvals: [] as ActionApproval[],
          auth_required_threads: [],
        },
      },
    });
    await h.start();
    expect(h.manager.totalPendingApprovals()).toBe(1);
    expect(h.manager.pendingApprovals()).toEqual([
      { hostId: "remote-2", approval: fromRemote2 },
    ]);

    const remote1 = h.socketFor("remote-1");
    const fromRemote1 = pendingApproval("ap-1", "t1");
    remote1?.deliverEvent(1, "global", {
      type: "approval_requested",
      approval: fromRemote1,
    });
    await flush();
    expect(h.manager.totalPendingApprovals()).toBe(2);
    expect(h.manager.pendingApprovals()).toEqual(
      expect.arrayContaining([{ hostId: "remote-1", approval: fromRemote1 }]),
    );
    expect(
      h.manager
        .pendingApprovals()
        .map((item) => item.hostId)
        .sort(),
    ).toEqual(["remote-1", "remote-2"]);

    remote1?.deliverEvent(2, "global", {
      type: "approval_resolved",
      approval: { ...fromRemote1, status: "approved" },
    });
    await flush();
    expect(h.manager.totalPendingApprovals()).toBe(1);
    expect(h.manager.pendingApprovals()).toEqual([
      { hostId: "remote-2", approval: fromRemote2 },
    ]);
  });

  it("browser_mode_connects_only_same_origin_host_and_writes_no_tokens", async () => {
    const h = createHarness({ platformMode: "web" });
    await h.start();

    expect(h.manager.hosts().map((host) => host.hostId)).toEqual(["local"]);
    expect(h.manager.get("remote-1")).toBeUndefined();
    expect(h.sockets).toHaveLength(1);
    expect(h.fetchCalls.some((call) => call.url.includes("/api/hosts"))).toBe(
      false,
    );
    for (let i = 0; i < window.localStorage.length; i++) {
      const key = window.localStorage.key(i) ?? "";
      const value = window.localStorage.getItem(key) ?? "";
      expect(key.toLowerCase()).not.toMatch(/token|auth|host/);
      expect(value.toLowerCase()).not.toMatch(/token|auth|host/);
      expect(value).not.toMatch(/[0-9a-f]{64}/i);
    }
  });
});

describe("HostManager reconnect global subscription", () => {
  it("fresh_global_subscribe_after_reconnect_restores_pending_approval", async () => {
    vi.useFakeTimers();
    try {
      const h = createHarness({ platformMode: "desktop" });
      await h.start();
      const subscribeCount = (hostId: string): number =>
        h.sockets
          .filter((socket) => socket.url.includes(hostId))
          .reduce(
            (total, socket) =>
              total +
              socket.sent.filter((frame) => frame.method === "global_subscribe")
                .length,
            0,
          );
      expect(subscribeCount("remote-1")).toBe(1);

      const first = h.socketFor("remote-1");
      expect(first).toBeDefined();
      first?.drop();
      await flush();
      expect(h.manager.get("remote-1")?.status).toBe("reconnecting");

      await vi.advanceTimersByTimeAsync(5_000);
      await flush();
      expect(h.manager.get("remote-1")?.status).toBe("connected");
      const remoteSockets = h.sockets.filter((socket) =>
        socket.url.includes("remote-1"),
      );
      expect(remoteSockets.length).toBeGreaterThan(1);
      const reconnected = remoteSockets[remoteSockets.length - 1];
      expect(
        reconnected?.sent.some((frame) => frame.method === "session.hello"),
      ).toBe(true);
      // A reconnecting host must re-subscribe the host-wide summary stream.
      expect(subscribeCount("remote-1")).toBe(2);

      const approval = pendingApproval("ap-reconnect", "t-reconnect");
      reconnected?.deliverEvent(1, "global", {
        type: "approval_requested",
        approval,
      });
      await flush();
      expect(h.manager.totalPendingApprovals()).toBe(1);
      expect(h.manager.pendingApprovals()).toEqual([
        { hostId: "remote-1", approval },
      ]);
    } finally {
      vi.useRealTimers();
    }
  });
});

/** Socket frames carry a plain thread row for the status-change summary. */
function authThread(threadId: string, status: ThreadStatus): Thread {
  return {
    thread_id: threadId,
    project_id: "p1",
    workspace_id: `ws-${threadId}`,
    title: threadId,
    status,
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

/** Counts latency probes sent on every socket of one pooled host. */
function pingCount(
  h: ReturnType<typeof createHarness>,
  hostId: string,
): number {
  return h.sockets
    .filter((socket) => socket.url.includes(hostId))
    .reduce(
      (total, socket) =>
        total +
        socket.sent.filter((frame) => frame.method === "session_ping").length,
      0,
    );
}

describe("HostManager summary freshness", () => {
  it("reconnect_hello_reissues_session_ping_and_refreshes_rtt", async () => {
    vi.useFakeTimers();
    try {
      const h = createHarness({ platformMode: "desktop" });
      await h.start();

      const before = pingCount(h, "remote-1");
      expect(before, "the initial connection probes latency").toBeGreaterThan(
        0,
      );
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");

      h.socketFor("remote-1")?.drop();
      await flush();
      expect(h.manager.get("remote-1")?.status).toBe("reconnecting");

      await vi.advanceTimersByTimeAsync(5_000);
      await flush();
      expect(h.manager.get("remote-1")?.status).toBe("connected");
      expect(h.manager.get("remote-1")?.descriptor?.host_id).toBe("remote-1");

      // A second `session.hello` must make the pool measure the new session,
      // not merely restore the previous latency value.
      expect(pingCount(h, "remote-1")).toBeGreaterThan(before);
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");
    } finally {
      vi.useRealTimers();
    }
  });

  it("thread_updated_non_auth_status_clears_auth_required_thread", async () => {
    const h = createHarness({ platformMode: "desktop" });
    await h.start();
    const socket = h.socketFor("remote-1");
    expect(socket).toBeDefined();

    socket?.deliverEvent(1, "global", {
      type: "auth_required",
      thread_id: "thread-auth",
      provider: "codex",
      message: "sign in required",
    });
    await flush();
    expect(h.manager.authRequiredThreads()).toEqual([
      { hostId: "remote-1", threadId: "thread-auth" },
    ]);

    // The auth prompt is stale once the same thread reports a normal status.
    socket?.deliverEvent(2, "global", {
      type: "thread_updated",
      thread: authThread("thread-auth", "idle"),
    });
    await flush();
    expect(h.manager.authRequiredThreads()).toEqual([]);
  });
});
