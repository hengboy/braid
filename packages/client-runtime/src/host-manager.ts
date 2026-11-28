import type {
  ActionApproval,
  Approval,
  GlobalSubscribeResult,
  HostDescriptor,
  RemoteHostSummary,
  ServerEvent,
} from "@braid/protocol-ts";
import { type FetchLike, HttpClient } from "./http-client";
import {
  type MakeSocket,
  RpcClient,
  type RpcConnectionStatus,
} from "./rpc-client";

/** How the workbench reaches hosts: a same-origin browser or the desktop shell. */
export type HostManagerPlatformMode = "web" | "desktop";

/** Endpoint and optional in-memory token of the host serving this client. */
export type LocalHostConfig = {
  hostId: string;
  httpUrl: string;
  wsUrl: string;
  /** Session token; a browser omits it and relies on the session cookie. */
  token?: string;
};

export type HostManagerOptions = {
  platformMode: HostManagerPlatformMode;
  local: LocalHostConfig;
  fetchImpl?: FetchLike;
  makeSocket?: MakeSocket;
  /** Delay between latency probes; omitted keeps only the connect-time probe. */
  pingIntervalMs?: number;
};

/** One host's clients, lifecycle status and last measured latency. */
export type HostConnection = {
  hostId: string;
  status: RpcConnectionStatus;
  http: HttpClient;
  rpc: RpcClient;
  /** Websocket origin of the host; the PTY channel derives its URL from it. */
  wsUrl: string;
  /** Session or device token held in memory only, never persisted. */
  token?: string;
  descriptor?: HostDescriptor;
  /** Last `session.ping` round trip, in milliseconds. */
  rttMs?: number;
  /** Registry metadata of a remote host; absent for the local host. */
  summary?: RemoteHostSummary;
};

/** A pending tool approval together with the host that reported it. */
export type PendingHostApproval = {
  hostId: string;
  approval: Approval;
};

/** A pending Quick Action approval together with its host. */
export type PendingHostActionApproval = {
  hostId: string;
  approval: ActionApproval;
};

/** A thread of one host that is waiting for provider authentication. */
export type HostAuthRequirement = {
  hostId: string;
  threadId: string;
};

/** Host-wide summary stream state mirrored from `global.subscribe`. */
type HostGlobalState = {
  approvals: Approval[];
  actionApprovals: ActionApproval[];
  authRequiredThreads: string[];
};

function emptyGlobalState(): HostGlobalState {
  return { approvals: [], actionApprovals: [], authRequiredThreads: [] };
}

function upsertById<T>(items: T[], item: T, id: (candidate: T) => string): T[] {
  const index = items.findIndex((candidate) => id(candidate) === id(item));
  if (index === -1) {
    return [...items, item];
  }
  const next = items.slice();
  next[index] = item;
  return next;
}

/**
 * Connection pool over every host the workbench can reach. Each host owns an
 * isolated `RpcClient` and `HttpClient`, so a failure, a reconnect or a version
 * skew of one host never disturbs its siblings.
 *
 * The local host connects first. In desktop mode the enabled remote hosts are
 * discovered from the local host registry, and each one is reached with a
 * runtime token fetched into memory only; browser mode connects strictly to the
 * same-origin host and never calls the registry or persists a credential.
 */
export class HostManager {
  private readonly options: HostManagerOptions;
  private readonly localHttp: HttpClient;
  private readonly connections = new Map<string, HostConnection>();
  private readonly globals = new Map<string, HostGlobalState>();
  private readonly updateListeners = new Set<() => void>();
  private readonly wireOffs = new Map<string, Array<() => void>>();
  private readonly latencyTimers = new Map<
    string,
    ReturnType<typeof setInterval>
  >();
  private activeHost: string;
  private started = false;

  constructor(options: HostManagerOptions) {
    this.options = options;
    this.activeHost = options.local.hostId;
    this.localHttp = new HttpClient({
      baseUrl: options.local.httpUrl,
      token: options.local.token,
      fetchImpl: options.fetchImpl,
    });
    const rpc = new RpcClient({
      hostId: options.local.hostId,
      url: options.local.wsUrl,
      token: options.local.token,
      makeSocket: options.makeSocket,
    });
    const local: HostConnection = {
      hostId: options.local.hostId,
      status: "idle",
      http: this.localHttp,
      rpc,
      wsUrl: options.local.wsUrl,
      token: options.local.token,
    };
    this.connections.set(local.hostId, local);
    this.globals.set(local.hostId, emptyGlobalState());
    this.wire(local);
  }

  /** Every pooled host, local first. */
  hosts(): HostConnection[] {
    return [...this.connections.values()];
  }

  /** One host's pooled connection, or `undefined` when it is not pooled. */
  get(hostId: string): HostConnection | undefined {
    return this.connections.get(hostId);
  }

  rpc(hostId: string): RpcClient | undefined {
    return this.connections.get(hostId)?.rpc;
  }

  http(hostId: string): HttpClient | undefined {
    return this.connections.get(hostId)?.http;
  }

  /** Host whose thread, project and workspace views are currently shown. */
  get activeHostId(): string {
    return this.activeHost;
  }

  /** Makes a pooled host active; returns `false` for an unknown host. */
  select(hostId: string): boolean {
    if (!this.connections.has(hostId)) {
      return false;
    }
    this.activeHost = hostId;
    this.notify();
    return true;
  }

  /** Subscribes to pool changes; returns an unsubscribe function. */
  onUpdate(listener: () => void): () => void {
    this.updateListeners.add(listener);
    return () => {
      this.updateListeners.delete(listener);
    };
  }

  /**
   * Connects the local host and, on desktop, every enabled remote host. One
   * unreachable or incompatible host settles on its own status without failing
   * the pool.
   */
  async start(): Promise<void> {
    if (this.started) {
      return;
    }
    this.started = true;
    const local = this.connections.get(this.options.local.hostId);
    if (local) {
      await this.connectHost(local);
    }
    if (this.options.platformMode === "desktop") {
      await this.refreshRemoteHosts();
    }
  }

  /** Closes every connection, cancels reconnects and clears latency probes. */
  stop(): void {
    this.started = false;
    for (const timer of this.latencyTimers.values()) {
      clearInterval(timer);
    }
    this.latencyTimers.clear();
    for (const [hostId, connection] of this.connections) {
      connection.rpc.close();
      for (const off of this.wireOffs.get(hostId) ?? []) {
        off();
      }
      this.wireOffs.delete(hostId);
    }
    this.notify();
  }

  /** Pending tool approvals across every host, with their origin host. */
  pendingApprovals(): PendingHostApproval[] {
    const items: PendingHostApproval[] = [];
    for (const [hostId, global] of this.globals) {
      for (const approval of global.approvals) {
        if (approval.status === "pending") {
          items.push({ hostId, approval });
        }
      }
    }
    return items;
  }

  /** Pending Quick Action approvals across every host. */
  pendingActionApprovals(): PendingHostActionApproval[] {
    const items: PendingHostActionApproval[] = [];
    for (const [hostId, global] of this.globals) {
      for (const approval of global.actionApprovals) {
        if (approval.status === "pending") {
          items.push({ hostId, approval });
        }
      }
    }
    return items;
  }

  /** Threads waiting for provider authentication, with their origin host. */
  authRequiredThreads(): HostAuthRequirement[] {
    const items: HostAuthRequirement[] = [];
    for (const [hostId, global] of this.globals) {
      for (const threadId of global.authRequiredThreads) {
        items.push({ hostId, threadId });
      }
    }
    return items;
  }

  /** Count of pending tool and Quick Action approvals over every host. */
  totalPendingApprovals(): number {
    let total = 0;
    for (const global of this.globals.values()) {
      total += global.approvals.filter(
        (approval) => approval.status === "pending",
      ).length;
      total += global.actionApprovals.filter(
        (approval) => approval.status === "pending",
      ).length;
    }
    return total;
  }

  private wire(connection: HostConnection): void {
    const offStatus = connection.rpc.onStatus((status) => {
      const previous = connection.status;
      connection.status = status;
      this.notify();
      if (
        status === "connected" &&
        previous !== "connected" &&
        connection.descriptor !== undefined
      ) {
        // A reconnect replaces the socket, so the host-wide summary stream it
        // carried is gone; re-subscribing makes approvals and auth prompts
        // issued while this host was unreachable visible again. The first
        // connection is subscribed by `connectHost` after its descriptor is
        // known, which this listener observes too late to duplicate. A new
        // session also needs a fresh latency measurement, and its probe timer
        // is re-armed in case the previous one was cleared.
        void this.subscribeGlobal(connection);
        void this.probeLatency(connection);
        this.scheduleLatencyProbe(connection);
      }
    });
    const offEvents = connection.rpc.onEvent((frame) => {
      this.handleEvent(connection.hostId, frame.event);
    });
    this.wireOffs.set(connection.hostId, [offStatus, offEvents]);
  }

  private async connectHost(connection: HostConnection): Promise<void> {
    try {
      connection.descriptor = await connection.rpc.connect();
    } catch {
      // The status listener already reports a failed or incompatible attempt.
      return;
    }
    await this.subscribeGlobal(connection);
    await this.probeLatency(connection);
    this.scheduleLatencyProbe(connection);
  }

  private async subscribeGlobal(connection: HostConnection): Promise<void> {
    let snapshot: GlobalSubscribeResult;
    try {
      snapshot = await connection.rpc.globalSubscribe();
    } catch {
      return;
    }
    this.applyGlobalSnapshot(connection.hostId, snapshot);
    this.notify();
  }

  private applyGlobalSnapshot(
    hostId: string,
    snapshot: GlobalSubscribeResult,
  ): void {
    this.globals.set(hostId, {
      approvals: [...snapshot.pending_approvals],
      actionApprovals: [...snapshot.pending_action_approvals],
      authRequiredThreads: [...snapshot.auth_required_threads],
    });
  }

  private async probeLatency(connection: HostConnection): Promise<void> {
    const startedAt = Date.now();
    try {
      await connection.rpc.ping();
    } catch {
      return;
    }
    connection.rttMs = Date.now() - startedAt;
    this.notify();
  }

  private scheduleLatencyProbe(connection: HostConnection): void {
    const interval = this.options.pingIntervalMs;
    if (interval === undefined || interval <= 0) {
      return;
    }
    const existing = this.latencyTimers.get(connection.hostId);
    if (existing !== undefined) {
      clearInterval(existing);
    }
    const timer = setInterval(() => {
      if (connection.status === "connected") {
        void this.probeLatency(connection);
      }
    }, interval);
    this.latencyTimers.set(connection.hostId, timer);
  }

  /**
   * Re-reads the local host registry and reconciles the pool: disabled or
   * removed hosts leave, new hosts join, and an endpoint change reconnects.
   */
  private async refreshRemoteHosts(): Promise<void> {
    let summaries: RemoteHostSummary[];
    try {
      summaries = await this.localHttp.listHosts();
    } catch {
      return;
    }
    const localHostId = this.options.local.hostId;
    const enabled = summaries.filter(
      (summary) => summary.enabled && summary.host_id !== localHostId,
    );
    const wanted = new Set(enabled.map((summary) => summary.host_id));
    for (const hostId of [...this.connections.keys()]) {
      if (hostId !== localHostId && !wanted.has(hostId)) {
        this.removeHost(hostId);
      }
    }
    const additions: Array<Promise<void>> = [];
    for (const summary of enabled) {
      const existing = this.connections.get(summary.host_id);
      if (!existing) {
        additions.push(this.addRemoteHost(summary));
        continue;
      }
      const endpointChanged =
        existing.summary !== undefined &&
        (existing.summary.base_url !== summary.base_url ||
          existing.summary.ws_url !== summary.ws_url);
      existing.summary = summary;
      if (endpointChanged) {
        this.removeHost(summary.host_id);
        additions.push(this.addRemoteHost(summary));
      }
    }
    await Promise.allSettled(additions);
    this.notify();
  }

  private async addRemoteHost(summary: RemoteHostSummary): Promise<void> {
    let token: string;
    let httpUrl: string;
    let wsUrl: string;
    try {
      const credentials = await this.localHttp.getHostCredentials(
        summary.host_id,
      );
      token = credentials.token;
      httpUrl = credentials.base_url || summary.base_url;
      wsUrl = credentials.ws_url || summary.ws_url;
    } catch {
      return;
    }
    const http = new HttpClient({
      baseUrl: httpUrl,
      token,
      fetchImpl: this.options.fetchImpl,
    });
    const rpc = new RpcClient({
      hostId: summary.host_id,
      url: wsUrl,
      token,
      makeSocket: this.options.makeSocket,
    });
    const connection: HostConnection = {
      hostId: summary.host_id,
      status: "idle",
      http,
      rpc,
      wsUrl,
      token,
      summary,
    };
    this.connections.set(summary.host_id, connection);
    this.globals.set(summary.host_id, emptyGlobalState());
    this.wire(connection);
    await this.connectHost(connection);
  }

  private removeHost(hostId: string): void {
    const connection = this.connections.get(hostId);
    this.connections.delete(hostId);
    this.globals.delete(hostId);
    const timer = this.latencyTimers.get(hostId);
    if (timer !== undefined) {
      clearInterval(timer);
      this.latencyTimers.delete(hostId);
    }
    for (const off of this.wireOffs.get(hostId) ?? []) {
      off();
    }
    this.wireOffs.delete(hostId);
    connection?.rpc.close();
    if (this.activeHost === hostId) {
      this.activeHost = this.options.local.hostId;
    }
    this.notify();
  }

  private handleEvent(hostId: string, event: ServerEvent): void {
    if (event.type === "remote_hosts_updated") {
      if (
        hostId === this.options.local.hostId &&
        this.options.platformMode === "desktop"
      ) {
        void this.refreshRemoteHosts();
      }
      return;
    }
    const global = this.globals.get(hostId);
    if (!global) {
      return;
    }
    switch (event.type) {
      case "approval_requested":
      case "approval_resolved":
        global.approvals = upsertById(
          global.approvals,
          event.approval,
          (approval) => approval.approval_id,
        );
        break;
      case "action_approval_requested":
      case "action_approval_resolved":
        global.actionApprovals = upsertById(
          global.actionApprovals,
          event.approval,
          (approval) => approval.approval_id,
        );
        break;
      case "auth_required":
        if (!global.authRequiredThreads.includes(event.thread_id)) {
          global.authRequiredThreads = [
            ...global.authRequiredThreads,
            event.thread_id,
          ];
        }
        break;
      case "thread_updated":
        // A live status change retires a stale sign-in prompt for that thread;
        // `auth_required` itself is announced by its dedicated event.
        if (
          event.thread.status !== "auth_required" &&
          global.authRequiredThreads.includes(event.thread.thread_id)
        ) {
          global.authRequiredThreads = global.authRequiredThreads.filter(
            (threadId) => threadId !== event.thread.thread_id,
          );
        }
        break;
      default:
        return;
    }
    this.notify();
  }

  private notify(): void {
    for (const listener of this.updateListeners) {
      try {
        listener();
      } catch {
        // A failing listener must not break the connection pool.
      }
    }
  }
}
