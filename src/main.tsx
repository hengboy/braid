import {
  createBraidStore,
  type HostConnection,
  HostManager,
  type RegisteredRemoteHostStatus,
} from "@braid/client-runtime";
import type {
  CreateRemoteHostRequest,
  EventEnvelope,
  ThreadSubscribeResult,
  UpdateRemoteHostRequest,
} from "@braid/protocol-ts";
import { StrictMode, useCallback, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { App, type AppHostManager, type BraidClient } from "./app/App";
import {
  FatalShell,
  formatErrorDetails,
  reportWorkbenchError,
  WorkbenchErrorBoundary,
} from "./app/ErrorBoundary";
import { createEventBatcher, shouldAcceptHostFrame } from "./app/event-batcher";
import { AppProviders } from "./app/providers";
import { ApprovalPopover } from "./features/approval-popover";
import type { HostConnectionStatus, HostSwitcherHost } from "./features/hosts";
import { I18nProvider, readStoredLanguage, translate } from "./lib/i18n";
import { initializeTheme, ThemeProvider } from "./lib/theme";
import { getPlatform, type Platform } from "./platform";
import "./index.css";

/** Delay between latency probes of one pooled host. */
const LATENCY_PROBE_INTERVAL_MS = 30_000;
/**
 * Maximum time first paint waits for initial local hydration before mounting
 * the workbench anyway so a slow host never leaves `#root` blank.
 */
const LOCAL_HYDRATION_TIMEOUT_MS = 3_000;

function reloadSurface(
  platform?: Pick<Platform, "windowControl"> | null,
): void {
  if (platform?.windowControl) {
    void platform.windowControl("reload").catch(() => {
      if (typeof window !== "undefined") {
        window.location.reload();
      }
    });
    return;
  }
  if (typeof window !== "undefined") {
    window.location.reload();
  }
}

function renderFatalFallback(
  platform: Pick<Platform, "logWebview" | "windowControl"> | null | undefined,
  source: string,
  error: unknown,
): void {
  reportWorkbenchError(platform, source, error);
  const container = document.getElementById("root");
  if (!container) {
    return;
  }
  const language = readStoredLanguage();
  const { message, detail } = formatErrorDetails(error, (source, vars) =>
    translate(language, source, vars),
  );
  createRoot(container).render(
    <ThemeProvider>
      <I18nProvider language={language}>
        <FatalShell
          title={translate(language, "Braid failed to start")}
          message={message}
          detail={detail}
          onReload={() => reloadSurface(platform)}
        />
      </I18nProvider>
    </ThemeProvider>,
  );
}

let globalHandlersInstalled = false;

function installGlobalRecoveryHandlers(platform: Platform): void {
  if (globalHandlersInstalled || typeof window === "undefined") {
    return;
  }
  globalHandlersInstalled = true;
  window.addEventListener("error", (event) => {
    reportWorkbenchError(
      platform,
      "window.error",
      event.error ?? event.message,
      event.filename
        ? `${event.filename}:${event.lineno}:${event.colno}`
        : undefined,
    );
  });
  window.addEventListener("unhandledrejection", (event) => {
    reportWorkbenchError(platform, "window.unhandledrejection", event.reason);
  });
  if (platform.mode === "desktop") {
    window.addEventListener("keydown", (event) => {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "r"
      ) {
        event.preventDefault();
        reloadSurface(platform);
      }
    });
  }
}

// Applied before React mounts so the first paint already uses the stored theme.
initializeTheme();

/** Switcher status for one pooled connection. */
function switcherStatus(
  status: HostConnection["status"],
): HostConnectionStatus {
  switch (status) {
    case "connected":
      return "connected";
    case "connecting":
      return "connecting";
    case "reconnecting":
      return "reconnecting";
    case "incompatible":
      return "incompatible";
    default:
      // `idle` and `closed` have no live connection to show.
      return "offline";
  }
}

/** Switcher status for a peer the pool holds no connection for. */
function registeredStatus(
  status: RegisteredRemoteHostStatus,
): HostConnectionStatus {
  switch (status) {
    case "connected":
      return "connected";
    case "connecting":
      return "connecting";
    case "reconnecting":
      return "reconnecting";
    case "incompatible":
      return "incompatible";
    default:
      // A closed, offline or credential-failed peer is not reachable.
      return "offline";
  }
}

type WorkbenchProps = {
  manager: HostManager;
  clientFor: (connection: HostConnection) => BraidClient;
  adapter: AppHostManager;
};

/**
 * Renders the workbench for the active host of the connection pool. Switching
 * hosts hands `App` another host's client over the same shared store, so every
 * host keeps its own thread, workspace and event slices.
 */
function Workbench({ manager, clientFor, adapter }: WorkbenchProps) {
  const subscribe = useCallback(
    (listener: () => void) => manager.onUpdate(listener),
    [manager],
  );
  const getActiveHostId = useCallback(() => manager.activeHostId, [manager]);
  const activeHostId = useSyncExternalStore(
    subscribe,
    getActiveHostId,
    getActiveHostId,
  );
  const connection = manager.get(activeHostId);
  if (!connection) {
    return null;
  }
  return <App client={clientFor(connection)} manager={adapter} />;
}

/** One pooled host's client together with the listeners it owns. */
type ClientEntry = {
  connection: HostConnection;
  client: BraidClient;
  /** Releases every listener this client registered on its connection. */
  dispose: () => void;
};

/**
 * Renders the approval reminder window. It owns no host connection or manager:
 * the shell hands it its entries and routes an opened entry back to the main
 * window. Returns whether this page is the reminder surface.
 */
function bootstrapApprovalPopover(): boolean {
  if (
    new URLSearchParams(window.location.search).get("surface") !==
    "approval-popover"
  ) {
    return false;
  }
  const container = document.getElementById("root");
  if (!container) {
    throw new Error(
      translate(readStoredLanguage(), "missing #root mount point"),
    );
  }
  // The window is borderless, so the page behind the card stays transparent.
  document.body.dataset.surface = "approval-popover";
  const language = readStoredLanguage();
  createRoot(container).render(
    <StrictMode>
      <ThemeProvider>
        <I18nProvider language={language}>
          <ApprovalPopover />
        </I18nProvider>
      </ThemeProvider>
    </StrictMode>,
  );
  return true;
}

async function bootstrap(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) {
    throw new Error(
      translate(readStoredLanguage(), "missing #root mount point"),
    );
  }

  const platform = await getPlatform();
  const endpoint = await platform.getLocalHostEndpoint();
  const localHostId = endpoint.host_id ?? "local";
  const store = createBraidStore();

  const manager = new HostManager({
    platformMode: platform.mode === "desktop" ? "desktop" : "web",
    local: {
      hostId: localHostId,
      httpUrl: endpoint.base_url,
      wsUrl: endpoint.ws_url,
      token: endpoint.token,
    },
    pingIntervalMs: LATENCY_PROBE_INTERVAL_MS,
  });

  /** Clients are rebuilt only when a pooled connection is replaced. */
  const clients = new Map<string, ClientEntry>();

  /** In-flight first load per host, awaited only for the local host. */
  const hydrations = new Map<string, Promise<void>>();

  /**
   * Loads the descriptor, project list and first project's thread list a
   * connected host serves. A browser without a session keeps the pairing dialog
   * visible, so a rejected read leaves the slice untouched.
   */
  const hydrate = (connection: HostConnection): Promise<void> => {
    const descriptor = connection.descriptor ?? connection.rpc.descriptor;
    if (descriptor) {
      store.setHostDescriptor(connection.hostId, descriptor);
    }
    return (async () => {
      try {
        const projects = await connection.http.listProjects();
        store.setProjects(connection.hostId, projects);
        const projectId = projects[0]?.project_id;
        if (projectId !== undefined) {
          store.setThreads(
            connection.hostId,
            projectId,
            await connection.http.listThreads(projectId),
          );
        }
      } catch {
        // The host is unreachable or the session is missing.
      }
      // Seed running background tasks across every thread so sidebar cards for
      // threads this tab has not subscribed to still show their live state.
      try {
        const tasks = await connection.http.listRunningBackgroundTasks();
        for (const task of tasks) {
          const existing = store
            .getState()
            .hosts[connection.hostId]?.backgroundTasksByThread[
              task.thread_id
            ]?.find((item) => item.task_id === task.task_id);
          if (existing && existing.updated_at >= task.updated_at) {
            continue;
          }
          store.applyEvent(connection.hostId, {
            seq: 0,
            stream_id: `thread:${task.thread_id}`,
            event: { type: "background_task_updated", task },
          });
        }
      } catch {
        // Older peers may not expose the running-task summary; live events still work.
      }
      // Seed every Agent Team Worker across threads so sidebar cards for
      // threads this tab has not subscribed to still list all of their
      // workers, including finished ones. Live summary events keep them fresh.
      try {
        const workers = await connection.http.listAgentTeamWorkers();
        for (const worker of workers) {
          store.applyEvent(connection.hostId, {
            seq: 0,
            stream_id: `thread:${worker.parent_thread_id}`,
            event: { type: "agent_team_worker_updated", worker },
          });
        }
      } catch {
        // Older peers may not expose the worker listing; snapshots and live events still work.
      }
    })();
  };

  const buildClient = (connection: HostConnection): ClientEntry => {
    const hostId = connection.hostId;
    const { http, rpc } = connection;
    /** Thread the workbench shows for this host, re-subscribed on reconnect. */
    let activeThreadId: string | null = null;
    /**
     * Inactive pooled hosts never mount App, so their clients keep accepting
     * every frame until the workbench arms the active-thread filter.
     */
    let activeThreadFilterArmed = false;

    /**
     * Requests the host's authoritative snapshot and merges it into this
     * host's slice. Only the reconnect and resync paths use it: the workbench
     * applies the snapshot its own `subscribeThread` call returns, so merging
     * it here as well would apply the same snapshot twice.
     */
    const mergeSnapshot = async (
      threadId: string,
    ): Promise<ThreadSubscribeResult | undefined> => {
      const snapshot = (await rpc.subscribeThread(
        threadId,
        store.getState().hosts[hostId]?.lastSeqByThread[threadId] ?? 0,
      )) as ThreadSubscribeResult | undefined;
      if (snapshot?.thread) {
        store.applySnapshot(hostId, threadId, snapshot);
      }
      return snapshot;
    };

    const client: BraidClient = {
      hostId,
      store,
      submit: (command) => {
        const { method, command_id: commandId, ...params } = command;
        return rpc.request(
          String(method),
          params,
          typeof commandId === "string" ? commandId : undefined,
        );
      },
      subscribeThread: async (threadId) => {
        activeThreadId = threadId;
        const lastSeq =
          store.getState().hosts[hostId]?.lastSeqByThread[threadId] ?? 0;
        const snapshot = (await rpc.subscribeThread(threadId, lastSeq)) as
          | ThreadSubscribeResult
          | undefined;
        // A bounded replay can drop events between the client's cursor and the window the host
        // kept, so the truncated snapshot is applied as an authoritative reset instead of an
        // incremental merge. It is idempotent with the workbench's own `applySnapshot`.
        if (snapshot?.thread && snapshot.replay_truncated) {
          store.applySnapshot(hostId, threadId, snapshot);
        }
        return snapshot;
      },
      setActiveThread: (threadId) => {
        activeThreadId = threadId;
        activeThreadFilterArmed = true;
      },
      reconnect: async () => {
        const descriptor = await rpc.connect();
        store.setHostDescriptor(hostId, descriptor);
        store.setProjects(hostId, await http.listProjects());
      },
      agentTeamWorkerTurns: (params) => rpc.agentTeamWorkerTurns(params),
      agentTeamPolicyUpdate: (params) => rpc.agentTeamPolicyUpdate(params),
      http,
      wsUrl: connection.wsUrl,
      baseUrl: http.baseUrl,
      // `/ws/pty` authenticates with the same token as `/ws/rpc`, sent as the
      // `auth.<token>` subprotocol instead of the JSON-RPC handshake.
      ptyToken: connection.token,
    };

    const eventBatcher = createEventBatcher((batch) => {
      store.applyEvents(hostId, batch);
    });

    // Every pooled host feeds its own store slice, so an inactive peer's
    // events never reach the active host's thread, turn or approval views.
    const disposers: Array<() => void> = [
      rpc.onEvent((frame) => {
        if (
          activeThreadFilterArmed &&
          !shouldAcceptHostFrame(frame.stream_id, activeThreadId, frame.event)
        ) {
          return;
        }
        const envelope: EventEnvelope = {
          seq: frame.seq,
          stream_id: frame.stream_id,
          event: frame.event,
          ...(typeof frame.hook_event_id === "string" &&
          frame.hook_event_id.length > 0
            ? { hook_event_id: frame.hook_event_id }
            : {}),
        };
        eventBatcher.push(envelope);
      }),
      () => eventBatcher.dispose(),
      rpc.onStatus((status) => {
        if (status !== "connected") {
          return;
        }
        void hydrate(connection);
        if (activeThreadId) {
          void mergeSnapshot(activeThreadId).catch(() => {
            // A reconnect that fails again is retried by the RPC client.
          });
        }
      }),
      store.onResync((resyncHostId, threadId) => {
        if (resyncHostId === hostId) {
          void mergeSnapshot(threadId).catch(() => {
            // The RPC client retries the connection on its own.
          });
        }
      }),
    ];

    return {
      connection,
      client,
      dispose: () => {
        for (const off of disposers) {
          off();
        }
      },
    };
  };

  /**
   * Reconciles the client map with the pool: a replaced connection and a
   * removed host both release the listeners their previous client owned.
   */
  const syncClients = () => {
    const live = new Set<string>();
    for (const connection of manager.hosts()) {
      live.add(connection.hostId);
      const cached = clients.get(connection.hostId);
      if (cached && cached.connection === connection) {
        continue;
      }
      cached?.dispose();
      hydrations.delete(connection.hostId);
      const entry = buildClient(connection);
      clients.set(connection.hostId, entry);
      if (connection.rpc.status === "connected") {
        hydrations.set(connection.hostId, hydrate(connection));
      }
    }
    for (const [hostId, entry] of [...clients]) {
      if (!live.has(hostId)) {
        entry.dispose();
        clients.delete(hostId);
        hydrations.delete(hostId);
      }
    }
  };

  const clientFor = (connection: HostConnection): BraidClient => {
    const cached = clients.get(connection.hostId);
    if (cached && cached.connection === connection) {
      return cached.client;
    }
    cached?.dispose();
    hydrations.delete(connection.hostId);
    const entry = buildClient(connection);
    clients.set(connection.hostId, entry);
    return entry.client;
  };

  const pendingForHost = (hostId: string): number =>
    manager.pendingApprovals().filter((item) => item.hostId === hostId).length;

  /** Registry requests run on the local host, which owns the peer table. */
  const localHttp = (): HostConnection["http"] | undefined =>
    manager.get(localHostId)?.http;

  const refreshAfter = (request: Promise<unknown>): Promise<unknown> =>
    request.then(() => manager.refreshHosts());

  const rowForConnection = (connection: HostConnection): HostSwitcherHost => ({
    hostId: connection.hostId,
    displayName:
      connection.descriptor?.display_name ??
      connection.summary?.display_name ??
      connection.hostId,
    kind:
      connection.hostId === localHostId ? "local_embedded" : "remote_headless",
    status: switcherStatus(connection.status),
    rttMs: connection.rttMs,
    pendingApprovals: pendingForHost(connection.hostId),
    enabled: connection.summary?.enabled ?? true,
    baseUrl: connection.summary?.base_url,
    credentialError:
      manager
        .registeredRemoteHosts?.()
        .find((registered) => registered.hostId === connection.hostId)
        ?.credentialError ?? null,
  });

  const adapter: AppHostManager = {
    hosts: (): HostSwitcherHost[] => {
      const rows = manager.hosts().map(rowForConnection);
      const pooled = new Set(rows.map((row) => row.hostId));
      for (const registered of manager.registeredRemoteHosts?.() ?? []) {
        if (pooled.has(registered.hostId)) {
          continue;
        }
        rows.push({
          hostId: registered.hostId,
          displayName: registered.summary.display_name,
          kind: "remote_headless",
          status: registeredStatus(registered.status),
          pendingApprovals: pendingForHost(registered.hostId),
          enabled: registered.enabled,
          baseUrl: registered.summary.base_url,
          credentialError: registered.credentialError,
        });
      }
      return rows;
    },
    totalPendingApprovals: () => manager.pendingApprovals().length,
    pendingApprovals: () => manager.pendingApprovals(),
    onUpdate: (listener) => manager.onUpdate(listener),
    activeHostId: () => manager.activeHostId,
    selectHost: (hostId) => {
      manager.select(hostId);
    },
    clientForHost: (hostId) => {
      const connection = manager.get(hostId);
      return connection ? clientFor(connection) : undefined;
    },
    addHost: (request: CreateRemoteHostRequest) => {
      const http = localHttp();
      if (!http) {
        return Promise.reject(
          new Error(
            translate(readStoredLanguage(), "the local host is not connected"),
          ),
        );
      }
      return refreshAfter(http.createHost(request));
    },
    editHost: (hostId: string, request: UpdateRemoteHostRequest) => {
      const http = localHttp();
      if (!http) {
        return Promise.reject(
          new Error(
            translate(readStoredLanguage(), "the local host is not connected"),
          ),
        );
      }
      return refreshAfter(http.updateHost(hostId, request));
    },
    toggleHost: (hostId: string, enabled: boolean) => {
      const http = localHttp();
      if (!http) {
        return Promise.reject(
          new Error(
            translate(readStoredLanguage(), "the local host is not connected"),
          ),
        );
      }
      return refreshAfter(http.updateHost(hostId, { enabled }));
    },
    removeHost: (hostId: string) => {
      const http = localHttp();
      if (!http) {
        return Promise.reject(
          new Error(
            translate(readStoredLanguage(), "the local host is not connected"),
          ),
        );
      }
      return refreshAfter(http.deleteHost(hostId));
    },
  };

  manager.onUpdate(syncClients);
  syncClients();
  // Only the local host's committed rows are awaited, bounded by a timeout so
  // a slow or stuck host never blocks first paint indefinitely.
  const localHydration = hydrations.get(localHostId);
  if (localHydration) {
    await Promise.race([
      localHydration,
      new Promise<void>((resolve) => {
        setTimeout(resolve, LOCAL_HYDRATION_TIMEOUT_MS);
      }),
    ]);
  }

  installGlobalRecoveryHandlers(platform);
  const handleReload = () => reloadSurface(platform);

  createRoot(container).render(
    <StrictMode>
      <ThemeProvider>
        <WorkbenchErrorBoundary
          onReload={handleReload}
          onError={(error, info) => {
            reportWorkbenchError(
              platform,
              "react.render",
              error,
              info.componentStack ?? undefined,
            );
          }}
        >
          <AppProviders>
            <Workbench
              manager={manager}
              clientFor={clientFor}
              adapter={adapter}
            />
          </AppProviders>
        </WorkbenchErrorBoundary>
      </ThemeProvider>
    </StrictMode>,
  );

  // The workbench is already mounted against the local host, so a slow or
  // unreachable peer delays only its own row and never the first paint.
  void manager.start().catch((error) => {
    reportWorkbenchError(platform, "host_manager.start", error);
  });
}

// The approval reminder window is a surface of its own: it never connects a
// host or builds the pool, so it is routed before the workbench bootstraps.
try {
  if (!bootstrapApprovalPopover()) {
    void bootstrap().catch(async (error) => {
      const platform = await getPlatform().catch(() => null);
      renderFatalFallback(platform, "bootstrap", error);
    });
  }
} catch (error) {
  renderFatalFallback(null, "bootstrap.popover", error);
}
