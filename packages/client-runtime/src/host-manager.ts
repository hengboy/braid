import type {
  ActionApproval,
  ActionApprovalOutcome,
  Approval,
  ApprovalDecision,
  GlobalSubscribeResult,
  HostDescriptor,
  RemoteHostCredentialsResponse,
  RemoteHostSummary,
  ServerEvent,
} from "@braid/protocol-ts";
import { upsertById } from "./collections";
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

/** Pool state of a remote host, including a peer that is not being pooled. */
export type RegisteredRemoteHostStatus =
  | "connected"
  | "connecting"
  | "reconnecting"
  | "incompatible"
  | "closed"
  | "offline"
  | "credential-failed";

/**
 * Registry metadata and pool state of one remote host known to the local host.
 * A disabled peer, or a peer whose credential exchange failed, stays listed
 * here while holding no connection.
 */
export type RegisteredRemoteHost = {
  hostId: string;
  summary: RemoteHostSummary;
  enabled: boolean;
  status: RegisteredRemoteHostStatus;
  /** Last failed credential exchange; cleared once an exchange succeeds. */
  credentialError: string | null;
};

/** A peer's registry metadata plus the last failure keeping it unpooled. */
type RemoteHostRegistration = {
  summary: RemoteHostSummary;
  credentialError: string | null;
};

function emptyGlobalState(): HostGlobalState {
  return { approvals: [], actionApprovals: [], authRequiredThreads: [] };
}

/** Resolved approval entries retained per host, dropping oldest resolutions first. */
export const MAX_GLOBAL_APPROVAL_HISTORY = 200;

/**
 * Keeps every pending approval plus the newest resolved entries up to `limit`.
 * Resolutions are moved to the newest position before capping, so the oldest
 * resolved entries are dropped by resolution order.
 */
function capApprovalHistory<T extends { status: string }>(
  items: T[],
  limit: number,
): T[] {
  let resolved = 0;
  for (const item of items) {
    if (item.status !== "pending") {
      resolved += 1;
    }
  }
  if (resolved <= limit) {
    return items;
  }
  let drop = resolved - limit;
  const next: T[] = [];
  for (const item of items) {
    if (item.status !== "pending" && drop > 0) {
      drop -= 1;
      continue;
    }
    next.push(item);
  }
  return next;
}

/** Upserts one approval, moving a resolved approval to the newest position. */
function upsertApprovalHistory<
  T extends { approval_id: string; status: string },
>(items: T[], incoming: T, resolved: boolean): T[] {
  const base = resolved
    ? items.filter((item) => item.approval_id !== incoming.approval_id)
    : items;
  return capApprovalHistory(
    upsertById(base, incoming, (item) => item.approval_id),
    MAX_GLOBAL_APPROVAL_HISTORY,
  );
}

/**
 * Immediate connection attempts made when a registry change replaces a peer's
 * connection. The discarded client also discards its backoff schedule, so the
 * replacement retries in place a few times before handing control back to the
 * new client's own reconnect schedule. A version skew stays terminal.
 */
const REPLACEMENT_ATTEMPTS = 5;

/** Dedicated browser storage key for the chosen active host id only. */
const ACTIVE_HOST_STORAGE_KEY = "braid.active-host";

function activeHostStorage(): Storage | null {
  if (typeof window === "undefined") {
    return null;
  }
  try {
    return window.localStorage ?? null;
  } catch {
    return null;
  }
}

function readStoredActiveHost(): string | null {
  const storage = activeHostStorage();
  if (!storage) {
    return null;
  }
  try {
    const hostId = storage.getItem(ACTIVE_HOST_STORAGE_KEY);
    if (!hostId || hostId.length > 256) {
      return null;
    }
    return hostId;
  } catch {
    return null;
  }
}

function writeStoredActiveHost(hostId: string): void {
  const storage = activeHostStorage();
  if (!storage) {
    return;
  }
  try {
    storage.setItem(ACTIVE_HOST_STORAGE_KEY, hostId);
  } catch {
    // Storage may be unavailable or full; selection still lives in memory.
  }
}

function failureMessage(cause: unknown): string {
  if (cause instanceof Error && cause.message.length > 0) {
    return cause.message;
  }
  return typeof cause === "string" && cause.length > 0
    ? cause
    : "credential exchange failed";
}

/** Actionable guidance when a remote peer appears to reject the desktop origin. */
export function formatRemoteFailure(message: string): string {
  const lower = message.toLowerCase();
  const looksLikeOriginRejection =
    lower.includes("origin") ||
    lower.includes("403") ||
    lower.includes("forbidden") ||
    lower.includes("failed to fetch") ||
    lower.includes("socket error") ||
    lower.includes("connection closed");
  if (!looksLikeOriginRejection) {
    return message;
  }
  return `${message}. If this is a remote host, add app://braid to allowed_origins in its config.toml and restart it.`;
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
 *
 * The registry listing is the source of truth for which peers exist: a disabled
 * peer stays listed but unpooled, and a peer whose credential exchange fails is
 * listed with its error so the operator can repair it. Re-reading the registry
 * retries both, and replaces a connection whose target or token changed.
 */
export class HostManager {
  private readonly options: HostManagerOptions;
  private readonly localHttp: HttpClient;
  private readonly connections = new Map<string, HostConnection>();
  private readonly globals = new Map<string, HostGlobalState>();
  private readonly registrations = new Map<string, RemoteHostRegistration>();
  private readonly updateListeners = new Set<() => void>();
  private readonly wireOffs = new Map<string, Array<() => void>>();
  private readonly globalSubscriptions = new WeakMap<
    HostConnection,
    Promise<void>
  >();
  private readonly latencyTimers = new Map<
    string,
    ReturnType<typeof setInterval>
  >();
  private activeHost: string;
  private started = false;
  private refreshRun?: Promise<void>;
  private refreshDirty = false;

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

  /**
   * Every remote host the local registry knows, including disabled peers and
   * peers whose credential exchange failed. Unpooled peers report their
   * registry state instead of a live connection status.
   */
  registeredRemoteHosts(): RegisteredRemoteHost[] {
    const entries: RegisteredRemoteHost[] = [];
    for (const [hostId, registration] of this.registrations) {
      const connection = this.connections.get(hostId);
      let status: RegisteredRemoteHostStatus;
      if (connection !== undefined) {
        status = connection.status === "idle" ? "offline" : connection.status;
      } else if (registration.credentialError !== null) {
        status = "credential-failed";
      } else {
        status = "offline";
      }
      entries.push({
        hostId,
        summary: registration.summary,
        enabled: registration.summary.enabled,
        status,
        credentialError: registration.credentialError,
      });
    }
    return entries;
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
    writeStoredActiveHost(hostId);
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
      await this.refreshHosts();
    }
    this.restoreActiveHost();
  }

  /**
   * Restores the stored active host after startup connections are settled.
   * A stored host that is no longer pooled or connected falls back to local and
   * overwrites the stored selection so an unavailable peer is not retried.
   */
  private restoreActiveHost(): void {
    const stored = readStoredActiveHost();
    if (stored === null) {
      return;
    }
    const localHostId = this.options.local.hostId;
    if (stored === localHostId) {
      if (this.activeHost !== localHostId) {
        this.activeHost = localHostId;
        this.notify();
      }
      return;
    }
    const connection = this.connections.get(stored);
    if (connection !== undefined && connection.status === "connected") {
      if (this.activeHost !== stored) {
        this.activeHost = stored;
        this.notify();
      }
      return;
    }
    if (this.activeHost !== localHostId) {
      this.activeHost = localHostId;
    }
    writeStoredActiveHost(localHostId);
    this.notify();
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

  /**
   * Answers a pending tool approval on one host. The decision goes to that
   * host's socket only, so a cross-host inbox never answers the wrong peer. It
   * resolves once the decision is dispatched; the pending entry disappears when
   * the host publishes the resolution event, so a stalled peer never blocks the
   * operator from answering the next one.
   */
  respondApproval(
    hostId: string,
    threadId: string,
    approvalId: string,
    decision: "approve" | "reject" | ApprovalDecision,
  ): Promise<unknown> {
    const connection = this.connections.get(hostId);
    if (connection === undefined) {
      return Promise.reject(new Error(`host ${hostId} is not connected`));
    }
    void connection.rpc
      .respondApproval(threadId, approvalId, decision)
      .catch(() => undefined);
    return Promise.resolve();
  }

  /** Answers a pending Quick Action approval on one host; see `respondApproval`. */
  respondActionApproval(
    hostId: string,
    approvalId: string,
    outcome: ActionApprovalOutcome,
  ): Promise<unknown> {
    const connection = this.connections.get(hostId);
    if (connection === undefined) {
      return Promise.reject(new Error(`host ${hostId} is not connected`));
    }
    void connection.rpc
      .respondActionApproval(approvalId, outcome)
      .catch(() => undefined);
    return Promise.resolve();
  }

  /**
   * Re-reads the local host registry and reconciles the pool. Concurrent calls
   * coalesce into one run: a call made while a pass is in flight marks the run
   * dirty, and the follow-up pass picks up whatever changed meanwhile.
   */
  async refreshHosts(): Promise<void> {
    if (!this.started) {
      return;
    }
    const inFlight = this.refreshRun;
    if (inFlight !== undefined) {
      this.refreshDirty = true;
      return inFlight;
    }
    const run = this.runRefreshes().finally(() => {
      this.refreshRun = undefined;
    });
    this.refreshRun = run;
    return run;
  }

  private async runRefreshes(): Promise<void> {
    do {
      this.refreshDirty = false;
      await this.reconcileRemoteHosts();
    } while (this.refreshDirty && this.started);
  }

  private wire(connection: HostConnection): void {
    const offStatus = connection.rpc.onStatus((status) => {
      const previous = connection.status;
      connection.status = status;
      if (status === "connected") {
        connection.descriptor =
          connection.rpc.descriptor ?? connection.descriptor;
        // Every connected socket, whether from `connectHost` or a manual
        // `rpc.connect()`, carries its own host-wide summary stream. The
        // in-flight dedupe keeps `connectHost` and this listener from doubling
        // the request on the initial connection.
        void this.subscribeGlobal(connection);
        if (previous === "reconnecting") {
          // A reconnect replaces the socket; re-arm the latency measurement
          // and probe timer in case the previous one was cleared.
          void this.probeLatency(connection);
          this.scheduleLatencyProbe(connection);
        }
      } else {
        // The subscription belonged to the lost socket, so a fresh connect
        // must subscribe again. A lost socket also invalidates the latency
        // reading, and the summary snapshot stays stale until `global.subscribe`
        // answers on the next session.
        this.globalSubscriptions.delete(connection);
        connection.rttMs = undefined;
        if (previous === "connected") {
          this.globals.set(connection.hostId, emptyGlobalState());
        }
      }
      this.notify();
    });
    const offEvents = connection.rpc.onEvent((frame) => {
      this.handleEvent(connection.hostId, frame.event);
    });
    this.wireOffs.set(connection.hostId, [offStatus, offEvents]);
  }

  private async connectHost(connection: HostConnection): Promise<void> {
    try {
      connection.descriptor = await connection.rpc.connect();
    } catch (cause) {
      // The status listener already reports a failed or incompatible attempt.
      const registration = this.registrations.get(connection.hostId);
      if (registration !== undefined && connection.summary !== undefined) {
        registration.credentialError = formatRemoteFailure(
          failureMessage(cause),
        );
        this.notify();
      }
      return;
    }
    const registration = this.registrations.get(connection.hostId);
    if (registration !== undefined) {
      registration.credentialError = null;
    }
    await this.subscribeGlobal(connection);
    await this.probeLatency(connection);
    this.scheduleLatencyProbe(connection);
  }

  private subscribeGlobal(connection: HostConnection): Promise<void> {
    const existing = this.globalSubscriptions.get(connection);
    if (existing !== undefined) {
      return existing;
    }
    const subscription = this.runGlobalSubscription(connection).catch(() => {
      // A failed subscription must not pin the dedupe entry, or the next
      // reconnect could never retry it.
      if (this.globalSubscriptions.get(connection) === subscription) {
        this.globalSubscriptions.delete(connection);
      }
    });
    this.globalSubscriptions.set(connection, subscription);
    return subscription;
  }

  private async runGlobalSubscription(
    connection: HostConnection,
  ): Promise<void> {
    const snapshot = await connection.rpc.globalSubscribe();
    this.applyGlobalSnapshot(connection.hostId, snapshot);
    this.notify();
  }

  private applyGlobalSnapshot(
    hostId: string,
    snapshot: GlobalSubscribeResult,
  ): void {
    this.globals.set(hostId, {
      approvals: capApprovalHistory(
        [...snapshot.pending_approvals],
        MAX_GLOBAL_APPROVAL_HISTORY,
      ),
      actionApprovals: capApprovalHistory(
        [...snapshot.pending_action_approvals],
        MAX_GLOBAL_APPROVAL_HISTORY,
      ),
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
   * Reconciles the pool with one registry read: removed and disabled peers
   * leave, new and repairing peers join, and a peer whose target URL or token
   * changed is replaced rather than left talking to the old target.
   */
  private async reconcileRemoteHosts(): Promise<void> {
    let summaries: RemoteHostSummary[];
    try {
      summaries = await this.localHttp.listHosts();
    } catch {
      return;
    }
    if (!this.started) {
      return;
    }
    const localHostId = this.options.local.hostId;
    const remote = summaries.filter(
      (summary) => summary.host_id !== localHostId,
    );
    const known = new Set(remote.map((summary) => summary.host_id));
    for (const hostId of [...this.connections.keys()]) {
      if (hostId !== localHostId && !known.has(hostId)) {
        this.disposeHost(hostId);
      }
    }
    for (const hostId of [...this.registrations.keys()]) {
      if (!known.has(hostId)) {
        this.registrations.delete(hostId);
      }
    }
    const work: Array<Promise<void>> = [];
    for (const summary of remote) {
      const previous = this.registrations.get(summary.host_id);
      this.registrations.set(summary.host_id, {
        summary,
        credentialError: previous?.credentialError ?? null,
      });
      const connection = this.connections.get(summary.host_id);
      if (!summary.enabled) {
        if (connection !== undefined) {
          this.disposeHost(summary.host_id);
        }
        continue;
      }
      if (connection === undefined) {
        work.push(this.openRemoteHost(summary, 1));
        continue;
      }
      const target = connection.summary;
      const changed =
        target !== undefined &&
        (target.base_url !== summary.base_url ||
          target.ws_url !== summary.ws_url ||
          target.token_id !== summary.token_id);
      if (changed) {
        this.disposeHost(summary.host_id);
        work.push(this.openRemoteHost(summary, REPLACEMENT_ATTEMPTS));
        continue;
      }
      connection.summary = summary;
    }
    await Promise.allSettled(work);
    this.notify();
  }

  /**
   * Fetches a peer's ephemeral credentials and connects to the registry target.
   * A failed exchange leaves the peer registered with its error and no socket.
   */
  private async openRemoteHost(
    summary: RemoteHostSummary,
    attempts: number,
  ): Promise<void> {
    const hostId = summary.host_id;
    let credentials: RemoteHostCredentialsResponse;
    try {
      credentials = await this.localHttp.getHostCredentials(hostId);
    } catch (cause) {
      this.recordCredentialFailure(hostId, cause);
      return;
    }
    // `stop()` or a newer pass may have superseded this attempt meanwhile.
    if (!this.started || this.connections.has(hostId)) {
      return;
    }
    const registration = this.registrations.get(hostId);
    if (registration === undefined) {
      return;
    }
    registration.credentialError = null;
    const budget = Math.max(1, attempts);
    for (let attempt = 1; attempt <= budget; attempt += 1) {
      const connection = this.buildConnection(hostId, credentials, summary);
      this.connections.set(hostId, connection);
      this.globals.set(hostId, emptyGlobalState());
      this.wire(connection);
      await this.connectHost(connection);
      if (connection.status === "connected" || !this.started) {
        return;
      }
      if (connection.status === "incompatible" || attempt === budget) {
        // A version skew is terminal, and the last attempt keeps its own
        // reconnect schedule so the peer stays visible as reconnecting.
        return;
      }
      this.disposeHost(hostId);
    }
  }

  private buildConnection(
    hostId: string,
    credentials: RemoteHostCredentialsResponse,
    summary: RemoteHostSummary,
  ): HostConnection {
    const wsUrl = credentials.ws_url || summary.ws_url;
    const http = new HttpClient({
      baseUrl: credentials.base_url || summary.base_url,
      token: credentials.token,
      fetchImpl: this.options.fetchImpl,
    });
    const rpc = new RpcClient({
      hostId,
      url: wsUrl,
      token: credentials.token,
      makeSocket: this.options.makeSocket,
    });
    return {
      hostId,
      status: "idle",
      http,
      rpc,
      wsUrl,
      token: credentials.token,
      summary,
    };
  }

  /** Drops any socket for the host and records why it could not be reached. */
  private recordCredentialFailure(hostId: string, cause: unknown): void {
    this.disposeHost(hostId);
    const registration = this.registrations.get(hostId);
    if (registration !== undefined) {
      registration.credentialError = failureMessage(cause);
    }
    this.notify();
  }

  /**
   * Removes a peer from the pool: its socket, listeners, latency timer, global
   * summary state and blockers all go, and the active host falls back to local.
   */
  private disposeHost(hostId: string): void {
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
      writeStoredActiveHost(this.options.local.hostId);
    }
    this.notify();
  }

  private handleEvent(hostId: string, event: ServerEvent): void {
    if (event.type === "remote_hosts_updated") {
      if (
        hostId === this.options.local.hostId &&
        this.options.platformMode === "desktop"
      ) {
        void this.refreshHosts();
      }
      return;
    }
    const global = this.globals.get(hostId);
    if (!global) {
      return;
    }
    switch (event.type) {
      case "approval_requested":
        global.approvals = upsertApprovalHistory(
          global.approvals,
          event.approval,
          false,
        );
        break;
      case "approval_resolved":
        global.approvals = upsertApprovalHistory(
          global.approvals,
          event.approval,
          true,
        );
        break;
      case "action_approval_requested":
        global.actionApprovals = upsertApprovalHistory(
          global.actionApprovals,
          event.approval,
          false,
        );
        break;
      case "action_approval_resolved":
        global.actionApprovals = upsertApprovalHistory(
          global.actionApprovals,
          event.approval,
          true,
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
