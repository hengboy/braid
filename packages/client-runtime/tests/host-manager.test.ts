/** @vitest-environment jsdom */

import type {
  ActionApproval,
  ActionApprovalOutcome,
  Approval,
  ApprovalDecision,
  HostDescriptor,
  HostKind,
  RemoteHostSummary,
  ServerEvent,
  Thread,
  ThreadStatus,
} from "@braid/protocol-ts";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  formatRemoteFailure,
  HostManager,
  type HostManagerOptions,
  MAX_GLOBAL_APPROVAL_HISTORY,
} from "../src/host-manager";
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
  minCompatible = 3,
): HostDescriptor {
  return {
    host_id: hostId,
    display_name: hostId,
    kind,
    os: "linux",
    arch: "x86_64",
    server_version: "0.1.0",
    protocol_version: 3,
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
      supports_issue_sync: false,
      supports_handoff: true,
      supports_workspace_reopen: false,
      supports_background_tasks: true,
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

/** Drains the nested microtasks of fake sockets, fetches and RPC replies. */
async function settle(ticks = 30): Promise<void> {
  for (let tick = 0; tick < ticks; tick += 1) {
    await Promise.resolve();
  }
}

/**
 * Public surface expected of the resilient pool. The cast keeps these tests
 * type-checkable while the implementation is still landing; every assertion
 * below observes the runtime boundary, not private state.
 */
type RegisteredHostView = {
  hostId?: string;
  host_id?: string;
  enabled?: boolean;
  status?: string;
  error?: string | null;
  credentialError?: string | null;
  errorMessage?: string | null;
  errorCode?: string | null;
  summary?: RemoteHostSummary;
  host?: RemoteHostSummary;
  remoteHost?: RemoteHostSummary;
};

type FutureHostManager = HostManager & {
  registeredRemoteHosts(): RegisteredHostView[];
  refreshHosts(): Promise<void>;
  respondApproval(
    hostId: string,
    threadId: string,
    approvalId: string,
    decision: "approve" | "reject" | ApprovalDecision,
  ): Promise<unknown>;
  respondActionApproval(
    hostId: string,
    approvalId: string,
    outcome: ActionApprovalOutcome,
  ): Promise<unknown>;
};

function futureApi(manager: HostManager): FutureHostManager {
  return manager as unknown as FutureHostManager;
}

function expectMethod(api: FutureHostManager, name: string): void {
  expect(
    typeof (api as unknown as Record<string, unknown>)[name],
    `${name} must be exposed on HostManager`,
  ).toBe("function");
}

function registryEntry(
  api: FutureHostManager,
  hostId: string,
): RegisteredHostView | undefined {
  const entries =
    typeof api.registeredRemoteHosts === "function"
      ? api.registeredRemoteHosts()
      : [];
  return entries.find(
    (entry) =>
      entry.hostId === hostId ||
      entry.host_id === hostId ||
      entry.summary?.host_id === hostId ||
      entry.host?.host_id === hostId ||
      entry.remoteHost?.host_id === hostId,
  );
}

function registrationEnabled(
  entry: RegisteredHostView | undefined,
): boolean | undefined {
  return entry?.summary?.enabled ?? entry?.enabled;
}

function registrationError(
  entry: RegisteredHostView | undefined,
): string | undefined {
  const raw =
    entry?.error ??
    entry?.credentialError ??
    entry?.errorMessage ??
    entry?.errorCode;
  return typeof raw === "string" && raw.length > 0 ? raw : undefined;
}

function pendingActionApproval(
  id: string,
  workspaceId: string,
): ActionApproval {
  return {
    approval_id: id,
    workspace_id: workspaceId,
    thread_id: null,
    action_id: `action-${id}`,
    command_sha256: "abc123",
    canonical_commands: ["echo hi"],
    status: "pending",
  };
}

async function refreshPool(
  h: ReturnType<typeof createHarness>,
  api: FutureHostManager,
  hosts: RemoteHostSummary[],
): Promise<void> {
  h.socketFor("local")?.deliverEvent(990, "global", {
    type: "remote_hosts_updated",
    hosts,
  });
  if (typeof api.refreshHosts === "function") {
    await api.refreshHosts();
  }
  await settle();
}

function liveSockets(
  h: ReturnType<typeof createHarness>,
  hostId: string,
): FakeRpcSocket[] {
  return h.sockets.filter(
    (socket) => socket.url.includes(hostId) && socket.readyState === 1,
  );
}

/** Socket fake: hello, global.subscribe and ping replies are deterministic. */
class FakeRpcSocket {
  readyState = 1;
  onopen?: () => void;
  onmessage?: (frame: unknown) => void;
  onclose?: () => void;
  onerror?: () => void;
  readonly sent: SentFrame[] = [];
  closeCalls = 0;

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
    this.closeCalls += 1;
    this.readyState = 3;
  }
}

type HarnessOptions = {
  platformMode: "web" | "desktop";
  hello?: Record<string, { minCompatible?: number; protocolVersion?: number }>;
  globalsByHost?: Record<string, unknown>;
  pingIntervalMs?: number;
  /** Registry answers; each read receives a fresh copy. */
  listHosts?: () => RemoteHostSummary[];
  /** Hosts whose POST /credentials exchange must fail. */
  failCredentials?: (hostId: string) => boolean;
  /** Initial connection attempts dropped before `session.hello`, by host. */
  failConnectAttempts?: Record<string, number>;
  /** Extra host ids that may appear in peer socket URLs. */
  extraHostIds?: string[];
};

function createHarness(options: HarnessOptions) {
  const fetchCalls: Array<{ url: string; method: string }> = [];
  const sockets: FakeRpcSocket[] = [];
  const descriptors: Record<string, HostDescriptor> = {
    local: descriptor("local", "local_embedded"),
    "remote-1": descriptor("remote-1", "remote_headless"),
    "remote-2": descriptor("remote-2", "remote_headless"),
  };
  for (const hostId of options.extraHostIds ?? []) {
    descriptors[hostId] = descriptor(hostId, "remote_headless");
  }
  for (const [hostId, skew] of Object.entries(options.hello ?? {})) {
    descriptors[hostId] = {
      ...descriptors[hostId],
      protocol_version: skew.protocolVersion ?? 3,
      min_compatible_protocol: skew.minCompatible ?? 3,
    };
  }
  const hostIdOf = (url: string): string =>
    Object.keys(descriptors).find((id) => url.includes(id)) ?? "local";
  const registryHosts =
    options.listHosts ??
    (() => [remoteSummary("remote-1"), remoteSummary("remote-2")]);
  const connectionFailures = { ...(options.failConnectAttempts ?? {}) };
  const hostFetchGates: Array<{
    hosts: RemoteHostSummary[];
    promise: Promise<void>;
    release: () => void;
  }> = [];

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
      const gate = hostFetchGates.shift();
      if (gate) {
        await gate.promise;
        return jsonResponse(200, { hosts: gate.hosts });
      }
      return jsonResponse(200, { hosts: [...registryHosts()] });
    }
    const credentials = /\/api\/hosts\/([^/]+)\/credentials$/.exec(path);
    if (credentials) {
      const hostId = credentials[1] ?? "";
      if (options.failCredentials?.(hostId)) {
        return jsonResponse(500, {
          code: "validation_failed",
          message: `credential exchange failed for ${hostId}`,
        });
      }
      const summary = registryHosts().find((item) => item.host_id === hostId);
      return jsonResponse(200, {
        host_id: hostId,
        base_url: summary?.base_url ?? `https://${hostId}.example`,
        ws_url: summary?.ws_url ?? `wss://${hostId}.example/ws/rpc`,
        token: summary?.token_id ?? `token-${hostId}`,
      });
    }
    return jsonResponse(200, {});
  };

  const makeSocket: MakeSocket = (url, protocols) => {
    const hostId = hostIdOf(url);
    const failures = connectionFailures[hostId] ?? 0;
    const shouldFail = failures > 0;
    if (shouldFail) {
      connectionFailures[hostId] = failures - 1;
    }
    const socket = new FakeRpcSocket(url, protocols, {
      hostId,
      descriptor: descriptors[hostId] as HostDescriptor,
      globalResult: options.globalsByHost?.[hostId] ?? emptySnapshot(),
    });
    sockets.push(socket);
    queueMicrotask(() => {
      if (shouldFail) {
        socket.drop();
      } else {
        socket.open();
      }
    });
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
    gateNextHostsFetch: (hosts: RemoteHostSummary[]) => {
      let release: () => void = () => undefined;
      const promise = new Promise<void>((resolve) => {
        release = resolve;
      });
      hostFetchGates.push({ hosts, promise, release });
      return () => release();
    },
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
        hello: { "remote-1": { minCompatible: 4 } },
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

  it("desktop_restores_persisted_remote_active_host_after_reload", async () => {
    const first = createHarness({ platformMode: "desktop" });
    await first.start();
    expect(first.manager.select("remote-1")).toBe(true);
    expect(window.localStorage.getItem("braid.active-host")).toBe("remote-1");
    first.manager.stop();

    const second = createHarness({ platformMode: "desktop" });
    await second.start();
    expect(second.manager.activeHostId).toBe("remote-1");
    expect(window.localStorage.getItem("braid.active-host")).toBe("remote-1");
  });

  it("desktop_falls_back_to_local_when_persisted_host_is_unavailable", async () => {
    window.localStorage.setItem("braid.active-host", "remote-1");
    const disabled = createHarness({
      platformMode: "desktop",
      listHosts: () => [
        { ...remoteSummary("remote-1"), enabled: false },
        remoteSummary("remote-2"),
      ],
    });
    await disabled.start();
    expect(disabled.manager.activeHostId).toBe("local");
    expect(window.localStorage.getItem("braid.active-host")).toBe("local");
    disabled.manager.stop();

    window.localStorage.setItem("braid.active-host", "remote-1");
    const removed = createHarness({
      platformMode: "desktop",
      listHosts: () => [remoteSummary("remote-2")],
    });
    await removed.start();
    expect(removed.manager.activeHostId).toBe("local");
    expect(window.localStorage.getItem("braid.active-host")).toBe("local");
    removed.manager.stop();

    window.localStorage.setItem("braid.active-host", "remote-1");
    const failed = createHarness({
      platformMode: "desktop",
      failCredentials: (hostId) => hostId === "remote-1",
    });
    await failed.start();
    expect(failed.manager.activeHostId).toBe("local");
    expect(window.localStorage.getItem("braid.active-host")).toBe("local");
  });

  it("disposing_active_remote_syncs_persisted_fallback_to_local", async () => {
    const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
    const h = createHarness({
      platformMode: "desktop",
      listHosts: () => hosts,
    });
    const api = futureApi(h.manager);
    await h.start();
    h.manager.select("remote-1");
    expect(window.localStorage.getItem("braid.active-host")).toBe("remote-1");

    hosts[0] = { ...remoteSummary("remote-1"), enabled: false, updated_at: 2 };
    await refreshPool(h, api, hosts);

    expect(h.manager.activeHostId).toBe("local");
    expect(window.localStorage.getItem("braid.active-host")).toBe("local");
  });
});

describe("HostManager reconnect global subscription", () => {
  it("manual_connect_after_initial_failure_subscribes_global_once_and_applies_snapshot", async () => {
    const approval = pendingApproval("ap-pair", "t-pair");
    const h = createHarness({
      platformMode: "web",
      failConnectAttempts: { local: 1 },
      globalsByHost: {
        local: {
          pending_approvals: [approval],
          pending_action_approvals: [] as ActionApproval[],
          auth_required_threads: [],
        },
      },
    });
    await h.start();
    await settle();
    expect(h.manager.get("local")?.status).toBe("reconnecting");
    expect(h.sockets).toHaveLength(1);
    expect(
      h.sockets
        .flatMap((socket) => socket.sent)
        .filter((frame) => frame.method === "global_subscribe"),
    ).toHaveLength(0);

    const rpc = h.manager.rpc("local");
    expect(rpc).toBeDefined();
    const statuses: string[] = [];
    rpc?.onStatus((status) => statuses.push(status));
    await rpc?.connect();
    await settle();

    // The manual connect goes reconnecting -> connecting -> connected, so the
    // connected transition must still trigger one global subscription.
    expect(statuses).toEqual(["connecting", "connected"]);
    expect(h.manager.get("local")?.status).toBe("connected");
    expect(h.sockets.length).toBeGreaterThan(1);
    const reconnected = h.sockets[h.sockets.length - 1];
    expect(
      reconnected?.sent.filter((frame) => frame.method === "global_subscribe"),
    ).toHaveLength(1);
    expect(
      h.sockets
        .flatMap((socket) => socket.sent)
        .filter((frame) => frame.method === "global_subscribe"),
    ).toHaveLength(1);
    expect(h.manager.pendingApprovals()).toEqual([
      { hostId: "local", approval },
    ]);
  });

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
    queued_count: 0,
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

describe("HostManager registry retention and failover", () => {
  it("ac008_disable_active_peer_closes_socket_clears_blockers_falls_back_and_retains_disabled_registration_then_reconnect", async () => {
    const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
    const h = createHarness({
      platformMode: "desktop",
      listHosts: () => hosts,
    });
    const api = futureApi(h.manager);
    await h.start();
    h.manager.select("remote-1");
    expect(h.manager.activeHostId).toBe("remote-1");

    const first = h.socketFor("remote-1");
    expect(first).toBeDefined();
    first?.deliverEvent(1, "global", {
      type: "approval_requested",
      approval: pendingApproval("ap-disable", "t-disable"),
    });
    first?.deliverEvent(2, "global", {
      type: "action_approval_requested",
      approval: pendingActionApproval("act-disable", "ws-disable"),
      workspace_id: "ws-disable",
    });
    first?.deliverEvent(3, "global", {
      type: "auth_required",
      thread_id: "auth-disable",
      provider: "codex",
      message: "sign in",
    });
    await settle();
    expect(
      h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
    ).toBe(true);
    expect(
      h.manager
        .pendingActionApprovals()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(true);
    expect(
      h.manager
        .authRequiredThreads()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(true);

    hosts[0] = { ...remoteSummary("remote-1"), enabled: false, updated_at: 2 };
    await refreshPool(h, api, hosts);

    expect(first?.closeCalls ?? 0).toBeGreaterThan(0);
    expect(h.manager.activeHostId).toBe("local");
    expect(h.manager.get("remote-1")?.status).not.toBe("connected");
    expect(
      h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(
      h.manager
        .pendingActionApprovals()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(
      h.manager
        .authRequiredThreads()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(h.manager.get("remote-2")?.status).toBe("connected");

    const disabled = registryEntry(api, "remote-1");
    expect(disabled, "disabled peer must stay registered").toBeDefined();
    expect(registrationEnabled(disabled)).toBe(false);
    expect(["offline", "disabled", "closed"]).toContain(disabled?.status);

    hosts[0] = { ...remoteSummary("remote-1"), updated_at: 3 };
    await refreshPool(h, api, hosts);
    expect(h.manager.get("remote-1")?.status).toBe("connected");
    expect(liveSockets(h, "remote-1")).toHaveLength(1);
    expect(registryEntry(api, "remote-1")?.status).toBe("connected");
  });

  it("ac008_remove_active_peer_falls_back_to_local_and_credential_failed_peer_stays_registered_with_error", async () => {
    const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
    const h = createHarness({
      platformMode: "desktop",
      listHosts: () => hosts,
      failCredentials: (hostId) => hostId === "remote-2",
    });
    const api = futureApi(h.manager);
    await h.start();
    const first = h.socketFor("remote-1");
    expect(first).toBeDefined();
    h.manager.select("remote-1");
    first?.deliverEvent(1, "global", {
      type: "approval_requested",
      approval: pendingApproval("ap-remove", "t-remove"),
    });
    await settle();
    expect(
      h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
    ).toBe(true);

    hosts.splice(0, 1);
    await refreshPool(h, api, hosts);

    expect(h.manager.activeHostId).toBe("local");
    expect(first?.closeCalls ?? 0).toBeGreaterThan(0);
    expect(
      h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(h.manager.get("remote-1")).toBeUndefined();
    expect(registryEntry(api, "remote-1")).toBeUndefined();

    const failed = registryEntry(api, "remote-2");
    expect(failed, "credential-failed peer must stay registered").toBeDefined();
    expect(registrationError(failed)).toBeDefined();
    expect(
      h.fetchCalls.some(
        (call) =>
          call.method === "POST" &&
          call.url.includes("/api/hosts/remote-2/credentials"),
      ),
    ).toBe(true);
  });

  it("ac008_failed_token_rotation_closes_old_socket_clears_blockers_and_retains_credential_error", async () => {
    let failRemote1 = false;
    const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
    const h = createHarness({
      platformMode: "desktop",
      listHosts: () => hosts,
      failCredentials: (hostId) => hostId === "remote-1" && failRemote1,
    });
    const api = futureApi(h.manager);
    await h.start();
    h.manager.select("remote-1");
    const first = h.socketFor("remote-1");
    expect(first).toBeDefined();
    first?.deliverEvent(1, "global", {
      type: "approval_requested",
      approval: pendingApproval("ap-rot", "t-rot"),
    });
    first?.deliverEvent(2, "global", {
      type: "action_approval_requested",
      approval: pendingActionApproval("act-rot", "ws-rot"),
      workspace_id: "ws-rot",
    });
    first?.deliverEvent(3, "global", {
      type: "auth_required",
      thread_id: "auth-rot",
      provider: "codex",
      message: "sign in",
    });
    await settle();
    expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");

    failRemote1 = true;
    hosts[0] = {
      ...remoteSummary("remote-1"),
      token_id: "token-1-rotation-failed",
      updated_at: 2,
    };
    await refreshPool(h, api, hosts);

    expect(first?.closeCalls ?? 0).toBeGreaterThan(0);
    expect(liveSockets(h, "remote-1")).toHaveLength(0);
    expect(h.manager.get("remote-1")?.rttMs).toBeUndefined();
    expect(h.manager.activeHostId).toBe("local");
    expect(
      h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(
      h.manager
        .pendingActionApprovals()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    expect(
      h.manager
        .authRequiredThreads()
        .some((item) => item.hostId === "remote-1"),
    ).toBe(false);
    const entry = registryEntry(api, "remote-1");
    expect(
      entry,
      "rotated peer must stay registered on credential failure",
    ).toBeDefined();
    expect(registrationError(entry)).toBeDefined();
    expect(
      h.fetchCalls.some(
        (call) =>
          call.method === "POST" &&
          call.url.includes("/api/hosts/remote-1/credentials"),
      ),
    ).toBe(true);
  });
});

describe("HostManager refresh, cleanup and cross-host routing", () => {
  it("ac009_offline_boot_peer_recovers_with_descriptor_global_subscribe_rtt_then_disconnect_clears_stale_state", async () => {
    vi.useFakeTimers();
    try {
      const h = createHarness({
        platformMode: "desktop",
        globalsByHost: {
          "remote-1": {
            pending_approvals: [pendingApproval("ap-offline", "t-offline")],
            pending_action_approvals: [
              pendingActionApproval("act-offline", "ws-offline"),
            ],
            auth_required_threads: ["auth-offline"],
          },
        },
        failConnectAttempts: { "remote-1": 1 },
      });
      await h.start();
      await settle();
      expect(h.manager.get("remote-1")?.status).toBe("reconnecting");

      await vi.advanceTimersByTimeAsync(1_000);
      await settle();
      expect(h.manager.get("remote-1")?.status).toBe("connected");
      const recoveredSockets = liveSockets(h, "remote-1");
      const recovered = recoveredSockets[recoveredSockets.length - 1];
      expect(
        recovered?.sent.some((frame) => frame.method === "session.hello"),
      ).toBe(true);
      expect(
        recovered?.sent.some((frame) => frame.method === "global_subscribe"),
      ).toBe(true);
      expect(h.manager.get("remote-1")?.descriptor?.host_id).toBe("remote-1");
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");
      expect(
        h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
      ).toBe(true);

      recovered?.drop();
      await settle();
      expect(h.manager.get("remote-1")?.status).toBe("reconnecting");
      expect(h.manager.get("remote-1")?.rttMs).toBeUndefined();
      expect(
        h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
      ).toBe(false);
      expect(
        h.manager
          .pendingActionApprovals()
          .some((item) => item.hostId === "remote-1"),
      ).toBe(false);
      expect(
        h.manager
          .authRequiredThreads()
          .some((item) => item.hostId === "remote-1"),
      ).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("ac009_mid_refresh_registry_update_is_coalesced_and_stop_blocks_late_writes", async () => {
    vi.useFakeTimers();
    try {
      const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
      const h = createHarness({
        platformMode: "desktop",
        listHosts: () => hosts,
        extraHostIds: ["remote-3", "remote-4"],
        pingIntervalMs: 1_000,
      });
      const api = futureApi(h.manager);
      await h.start();
      await settle();
      expect(vi.getTimerCount()).toBe(3);

      const stale = [remoteSummary("remote-1"), remoteSummary("remote-2")];
      const release = h.gateNextHostsFetch(stale);
      const local = h.socketFor("local");
      local?.deliverEvent(1, "global", {
        type: "remote_hosts_updated",
        hosts: stale,
      });
      await settle();
      hosts.push(remoteSummary("remote-3"));
      local?.deliverEvent(2, "global", {
        type: "remote_hosts_updated",
        hosts: [...hosts],
      });
      await settle();
      release();
      await settle();

      expect(h.manager.get("remote-3")?.status).toBe("connected");
      for (const hostId of ["remote-1", "remote-2", "remote-3"]) {
        expect(
          liveSockets(h, hostId),
          `${hostId} must keep exactly one live socket`,
        ).toHaveLength(1);
      }
      expect(vi.getTimerCount()).toBe(4);

      expectMethod(api, "refreshHosts");
      const socketCount = h.sockets.length;
      const fetchCount = h.fetchCalls.length;
      h.manager.stop();
      hosts.push(remoteSummary("remote-4"));
      local?.deliverEvent(3, "global", {
        type: "remote_hosts_updated",
        hosts: [...hosts],
      });
      await api.refreshHosts();
      await settle();
      expect(h.sockets.length).toBe(socketCount);
      expect(h.fetchCalls.length).toBe(fetchCount);
      expect(h.manager.get("remote-4")).toBeUndefined();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ac009_resolved_approvals_and_non_auth_thread_updates_are_pruned", async () => {
    const approval = pendingApproval("ap-prune", "t-prune");
    const action = pendingActionApproval("act-prune", "ws-prune");
    const h = createHarness({
      platformMode: "desktop",
      globalsByHost: {
        "remote-1": {
          pending_approvals: [approval],
          pending_action_approvals: [action],
          auth_required_threads: ["auth-prune"],
        },
      },
    });
    await h.start();
    expect(
      h.manager.pendingApprovals().filter((item) => item.hostId === "remote-1"),
    ).toHaveLength(1);
    expect(
      h.manager
        .pendingActionApprovals()
        .filter((item) => item.hostId === "remote-1"),
    ).toHaveLength(1);
    expect(
      h.manager
        .authRequiredThreads()
        .filter((item) => item.hostId === "remote-1"),
    ).toEqual([{ hostId: "remote-1", threadId: "auth-prune" }]);

    const socket = h.socketFor("remote-1");
    expect(socket).toBeDefined();
    socket?.deliverEvent(1, "global", {
      type: "approval_resolved",
      approval: { ...approval, status: "approved" },
    });
    socket?.deliverEvent(2, "global", {
      type: "action_approval_resolved",
      approval: { ...action, status: "allowed_once" },
      workspace_id: action.workspace_id,
    });
    socket?.deliverEvent(3, "global", {
      type: "thread_updated",
      thread: authThread("auth-prune", "idle"),
    });
    await settle();
    expect(
      h.manager.pendingApprovals().filter((item) => item.hostId === "remote-1"),
    ).toEqual([]);
    expect(
      h.manager
        .pendingActionApprovals()
        .filter((item) => item.hostId === "remote-1"),
    ).toEqual([]);
    expect(
      h.manager
        .authRequiredThreads()
        .filter((item) => item.hostId === "remote-1"),
    ).toEqual([]);
  });

  it("global_approval_history_keeps_pending_and_bounds_resolved_entries", async () => {
    const h = createHarness({ platformMode: "desktop" });
    await h.start();
    const socket = h.socketFor("remote-1");
    expect(socket).toBeDefined();
    const pending = pendingApproval("ap-pending", "t-pending");
    const pendingAction = pendingActionApproval("act-pending", "ws-pending");
    let seq = 0;
    const deliver = (event: ServerEvent): void => {
      seq += 1;
      socket?.deliverEvent(seq, "global", event);
    };
    deliver({ type: "approval_requested", approval: pending });
    deliver({
      type: "action_approval_requested",
      approval: pendingAction,
      workspace_id: pendingAction.workspace_id,
    });
    const overflow = 20;
    for (
      let index = 0;
      index < MAX_GLOBAL_APPROVAL_HISTORY + overflow;
      index += 1
    ) {
      const approval = pendingApproval(`ap-${index}`, `t-${index}`);
      deliver({ type: "approval_requested", approval });
      deliver({
        type: "approval_resolved",
        approval: { ...approval, status: "approved" },
      });
      const action = pendingActionApproval(`act-${index}`, "ws-bounded");
      deliver({
        type: "action_approval_requested",
        approval: action,
        workspace_id: action.workspace_id,
      });
      deliver({
        type: "action_approval_resolved",
        approval: { ...action, status: "allowed_once" },
        workspace_id: action.workspace_id,
      });
    }
    await settle();

    expect(h.manager.totalPendingApprovals()).toBe(2);
    expect(h.manager.pendingApprovals()).toEqual(
      expect.arrayContaining([{ hostId: "remote-1", approval: pending }]),
    );
    expect(
      h.manager
        .pendingActionApprovals()
        .some((item) => item.approval.approval_id === "act-pending"),
    ).toBe(true);

    type GlobalsView = {
      globals: Map<
        string,
        {
          approvals: Approval[];
          actionApprovals: ActionApproval[];
        }
      >;
    };
    const global = (h.manager as unknown as GlobalsView).globals.get(
      "remote-1",
    );
    expect(global?.approvals).toHaveLength(MAX_GLOBAL_APPROVAL_HISTORY + 1);
    expect(global?.actionApprovals).toHaveLength(
      MAX_GLOBAL_APPROVAL_HISTORY + 1,
    );
    expect(global?.approvals.some((item) => item.approval_id === "ap-0")).toBe(
      false,
    );
    expect(
      global?.approvals.some(
        (item) =>
          item.approval_id ===
          `ap-${MAX_GLOBAL_APPROVAL_HISTORY + overflow - 1}`,
      ),
    ).toBe(true);
    expect(
      global?.actionApprovals.some((item) => item.approval_id === "act-0"),
    ).toBe(false);
  });

  it("global_approval_history_drops_oldest_resolution_not_oldest_request", async () => {
    const h = createHarness({ platformMode: "desktop" });
    await h.start();
    const socket = h.socketFor("remote-1");
    expect(socket).toBeDefined();
    let seq = 0;
    const deliver = (event: ServerEvent): void => {
      seq += 1;
      socket?.deliverEvent(seq, "global", event);
    };
    const ids = Array.from(
      { length: MAX_GLOBAL_APPROVAL_HISTORY },
      (_, index) => `ap-${index}`,
    );
    for (const id of ids) {
      deliver({
        type: "approval_requested",
        approval: pendingApproval(id, `t-${id}`),
      });
    }
    const extra = pendingApproval("ap-extra", "t-extra");
    deliver({ type: "approval_requested", approval: extra });
    // Resolve the newest request first so it is the oldest resolution and the
    // one the bounded history must drop.
    deliver({
      type: "approval_resolved",
      approval: { ...extra, status: "approved" },
    });
    for (const id of ids) {
      deliver({
        type: "approval_resolved",
        approval: { ...pendingApproval(id, `t-${id}`), status: "approved" },
      });
    }
    await settle();

    type GlobalsView = {
      globals: Map<string, { approvals: Approval[] }>;
    };
    const global = (h.manager as unknown as GlobalsView).globals.get(
      "remote-1",
    );
    expect(global?.approvals).toHaveLength(MAX_GLOBAL_APPROVAL_HISTORY);
    expect(
      global?.approvals.some((item) => item.approval_id === "ap-extra"),
    ).toBe(false);
    expect(global?.approvals.some((item) => item.approval_id === "ap-0")).toBe(
      true,
    );
  });

  it("ac009_host_manager_respond_helpers_route_exact_payloads_to_the_target_host", async () => {
    const h = createHarness({ platformMode: "desktop" });
    const api = futureApi(h.manager);
    await h.start();
    expectMethod(api, "respondApproval");
    expectMethod(api, "respondActionApproval");

    const decision: ApprovalDecision = {
      outcome: "answered",
      modified_input: null,
      answer: "yes",
    };
    await api.respondApproval("remote-2", "t-route", "ap-route", decision);
    await api.respondActionApproval("remote-2", "act-route", "trust_always");
    await settle();

    const target = h.socketFor("remote-2");
    expect(target).toBeDefined();
    expect(
      target?.sent.find((frame) => frame.method === "approval_respond")?.params,
    ).toEqual({
      thread_id: "t-route",
      approval_id: "ap-route",
      decision,
    });
    expect(
      target?.sent.find((frame) => frame.method === "action_approval_respond")
        ?.params,
    ).toEqual({ approval_id: "act-route", outcome: "trust_always" });
    for (const hostId of ["local", "remote-1"]) {
      expect(
        h
          .socketFor(hostId)
          ?.sent.some(
            (frame) =>
              frame.method === "approval_respond" ||
              frame.method === "action_approval_respond",
          ),
      ).toBe(false);
    }
  });

  it("ac009_connected_peer_endpoint_and_token_changes_replace_socket_restart_subscription_rtt_and_keep_one_timer", async () => {
    vi.useFakeTimers();
    try {
      const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
      const h = createHarness({
        platformMode: "desktop",
        listHosts: () => hosts,
        pingIntervalMs: 1_000,
      });
      const api = futureApi(h.manager);
      await h.start();
      await settle();
      const first = h.socketFor("remote-1");
      expect(first).toBeDefined();
      first?.deliverEvent(1, "global", {
        type: "approval_requested",
        approval: pendingApproval("ap-swap", "t-swap"),
      });
      await settle();
      expect(
        h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
      ).toBe(true);

      hosts[0] = {
        ...remoteSummary("remote-1"),
        base_url: "https://remote-1-alt.example",
        ws_url: "wss://remote-1-alt.example/ws/rpc",
        token_id: "token-1-alt",
        updated_at: 2,
      };
      await refreshPool(h, api, hosts);

      expect(first?.closeCalls ?? 0).toBeGreaterThan(0);
      const replacement = liveSockets(h, "remote-1");
      expect(replacement).toHaveLength(1);
      const replacementSocket = replacement[0];
      expect(replacementSocket?.url).toContain("remote-1-alt");
      expect(
        replacementSocket?.sent.some(
          (frame) => frame.method === "global_subscribe",
        ),
      ).toBe(true);
      expect(h.manager.get("remote-1")?.descriptor?.host_id).toBe("remote-1");
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");
      expect(
        h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
      ).toBe(false);
      expect(vi.getTimerCount()).toBe(3);

      const second = replacementSocket;
      second?.deliverEvent(2, "global", {
        type: "approval_requested",
        approval: pendingApproval("ap-token", "t-token"),
      });
      await settle();
      hosts[0] = {
        ...(hosts[0] as RemoteHostSummary),
        token_id: "token-1-alt-2",
        updated_at: 3,
      };
      await refreshPool(h, api, hosts);

      expect(second?.closeCalls ?? 0).toBeGreaterThan(0);
      const afterToken = liveSockets(h, "remote-1");
      expect(afterToken).toHaveLength(1);
      expect(afterToken[0]?.protocols).toContain("auth.token-1-alt-2");
      expect(
        afterToken[0]?.sent.some(
          (frame) => frame.method === "global_subscribe",
        ),
      ).toBe(true);
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");
      expect(
        h.manager.pendingApprovals().some((item) => item.hostId === "remote-1"),
      ).toBe(false);
      expect(vi.getTimerCount()).toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("ac009_reconnecting_peer_token_rotation_disposes_stale_reconnect_and_connects_updated_target", async () => {
    vi.useFakeTimers();
    try {
      const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
      const h = createHarness({
        platformMode: "desktop",
        listHosts: () => hosts,
        failConnectAttempts: { "remote-1": 5 },
      });
      const api = futureApi(h.manager);
      await h.start();
      await settle();
      expect(h.manager.get("remote-1")?.status).toBe("reconnecting");
      const socketsBefore = h.sockets.length;
      expect(vi.getTimerCount()).toBeGreaterThan(0);

      hosts[0] = {
        ...remoteSummary("remote-1"),
        token_id: "token-1-reconnect",
        updated_at: 2,
      };
      await refreshPool(h, api, hosts);

      expect(h.manager.get("remote-1")?.status).toBe("connected");
      const live = liveSockets(h, "remote-1");
      expect(live).toHaveLength(1);
      const liveSocket = live[0];
      expect(liveSocket?.protocols).toContain("auth.token-1-reconnect");
      expect(
        liveSocket?.sent.some((frame) => frame.method === "session.hello"),
      ).toBe(true);
      expect(
        liveSocket?.sent.some((frame) => frame.method === "global_subscribe"),
      ).toBe(true);
      expect(typeof h.manager.get("remote-1")?.rttMs).toBe("number");

      await vi.advanceTimersByTimeAsync(30_000);
      await settle();
      expect(liveSockets(h, "remote-1")).toHaveLength(1);
      expect(
        h.sockets
          .slice(socketsBefore)
          .every((socket) => !socket.protocols.includes("auth.token-remote-1")),
      ).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("ac009_credential_failed_peer_recovers_after_updated_credentials_via_post", async () => {
    vi.useFakeTimers();
    try {
      let failing = true;
      const hosts = [remoteSummary("remote-1"), remoteSummary("remote-2")];
      const h = createHarness({
        platformMode: "desktop",
        listHosts: () => hosts,
        failCredentials: (hostId) => hostId === "remote-2" && failing,
        pingIntervalMs: 1_000,
      });
      const api = futureApi(h.manager);
      await h.start();
      await settle();
      expect(registryEntry(api, "remote-2")).toBeDefined();
      expect(registrationError(registryEntry(api, "remote-2"))).toBeDefined();
      const credentialCalls = h.fetchCalls.filter(
        (call) =>
          call.method === "POST" &&
          call.url.includes("/api/hosts/remote-2/credentials"),
      ).length;
      expect(credentialCalls).toBeGreaterThan(0);
      expect(h.manager.get("remote-1")?.status).toBe("connected");

      failing = false;
      hosts[1] = {
        ...remoteSummary("remote-2"),
        token_id: "token-2-repaired",
        updated_at: 2,
      };
      await refreshPool(h, api, hosts);

      const socket = h.socketFor("remote-2");
      expect(socket).toBeDefined();
      expect(h.manager.get("remote-2")?.status).toBe("connected");
      expect(h.manager.get("remote-2")?.descriptor?.host_id).toBe("remote-2");
      expect(
        socket?.sent.some((frame) => frame.method === "global_subscribe"),
      ).toBe(true);
      expect(typeof h.manager.get("remote-2")?.rttMs).toBe("number");
      expect(liveSockets(h, "remote-2")).toHaveLength(1);
      expect(vi.getTimerCount()).toBe(3);
      expect(registrationError(registryEntry(api, "remote-2"))).toBeUndefined();
      expect(
        h.fetchCalls.filter(
          (call) =>
            call.method === "POST" &&
            call.url.includes("/api/hosts/remote-2/credentials"),
        ).length,
      ).toBeGreaterThan(credentialCalls);
    } finally {
      vi.useRealTimers();
    }
  });

  it("formats actionable origin guidance for remote connection failures", () => {
    for (const message of [
      "origin is not accepted",
      "HTTP 403 forbidden",
      "Failed to fetch",
      "socket error",
      "connection closed during session.hello",
    ]) {
      const formatted = formatRemoteFailure(message);
      expect(formatted).toContain(message);
      expect(formatted).toContain("app://braid");
      expect(formatted).toContain("allowed_origins");
      expect(formatted).toContain("config.toml");
    }
    expect(formatRemoteFailure("protocol mismatch")).toBe("protocol mismatch");
  });
});
