import {
  createBraidStore,
  type HostConnection,
  HostManager,
} from "@braid/client-runtime";
import type { EventEnvelope, ThreadSubscribeResult } from "@braid/protocol-ts";
import { StrictMode, useCallback, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import { App, type AppHostManager, type BraidClient } from "./app/App";
import { AppProviders } from "./app/providers";
import type { HostConnectionStatus, HostSwitcherHost } from "./features/hosts";
import { getPlatform } from "./platform";
import "./index.css";

/** Delay between latency probes of one pooled host. */
const LATENCY_PROBE_INTERVAL_MS = 30_000;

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

async function bootstrap(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) {
    throw new Error("missing #root mount point");
  }

  const platform = await getPlatform();
  const endpoint = await platform.getLocalHostEndpoint();
  const localHostId = endpoint.host_id ?? "local";
  const store = createBraidStore();

  const manager = new HostManager({
    platformMode: platform.mode === "tauri" ? "desktop" : "web",
    local: {
      hostId: localHostId,
      httpUrl: endpoint.base_url,
      wsUrl: endpoint.ws_url,
      token: endpoint.token,
    },
    pingIntervalMs: LATENCY_PROBE_INTERVAL_MS,
  });

  /** Clients are rebuilt only when a pooled connection is replaced. */
  const clients = new Map<
    string,
    { connection: HostConnection; client: BraidClient }
  >();

  /** Loads the descriptor and project list a connected host serves. */
  const hydrate = (connection: HostConnection): void => {
    const descriptor = connection.descriptor ?? connection.rpc.descriptor;
    if (descriptor) {
      store.setHostDescriptor(connection.hostId, descriptor);
    }
    void connection.http
      .listProjects()
      .then((projects) => {
        store.setProjects(connection.hostId, projects);
      })
      .catch(() => {
        // A browser without a session keeps the pairing dialog visible.
      });
  };

  const buildClient = (connection: HostConnection): BraidClient => {
    const hostId = connection.hostId;
    const { http, rpc } = connection;
    /** Thread the workbench shows for this host, re-subscribed on reconnect. */
    let activeThreadId: string | null = null;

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
        const snapshot = (await rpc.subscribeThread(
          threadId,
          store.getState().hosts[hostId]?.lastSeqByThread[threadId] ?? 0,
        )) as ThreadSubscribeResult | undefined;
        // `thread_subscribe` answers with the authoritative snapshot; applying
        // it keeps a reloaded or switched thread aligned with the host.
        if (snapshot?.thread) {
          store.applySnapshot(hostId, threadId, snapshot);
        }
        return snapshot;
      },
      reconnect: async () => {
        const descriptor = await rpc.connect();
        store.setHostDescriptor(hostId, descriptor);
        store.setProjects(hostId, await http.listProjects());
      },
      http,
      wsUrl: connection.wsUrl,
      baseUrl: http.baseUrl,
      // `/ws/pty` authenticates with the same token as `/ws/rpc`, sent as the
      // `auth.<token>` subprotocol instead of the JSON-RPC handshake.
      ptyToken: connection.token,
      onEvent: (listener) =>
        rpc.onEvent((frame) => {
          const envelope: EventEnvelope = {
            seq: frame.seq,
            stream_id: frame.stream_id,
            event: frame.event,
          };
          listener(envelope);
        }),
    };

    rpc.onStatus((status) => {
      if (status !== "connected") {
        return;
      }
      hydrate(connection);
      if (activeThreadId) {
        void client.subscribeThread(activeThreadId).catch(() => {
          // A reconnect that fails again is retried by the RPC client.
        });
      }
    });

    store.onResync((resyncHostId, threadId) => {
      if (resyncHostId === hostId) {
        void client.subscribeThread(threadId).catch(() => {
          // The RPC client retries the connection on its own.
        });
      }
    });

    return client;
  };

  /**
   * Builds a client for every pooled connection outside render, and loads the
   * descriptor of hosts that were already connected when their client appeared.
   */
  const syncClients = () => {
    for (const connection of manager.hosts()) {
      const cached = clients.get(connection.hostId);
      if (cached && cached.connection === connection) {
        continue;
      }
      const client = buildClient(connection);
      clients.set(connection.hostId, { connection, client });
      if (connection.rpc.status === "connected") {
        hydrate(connection);
      }
    }
  };

  const clientFor = (connection: HostConnection): BraidClient => {
    const cached = clients.get(connection.hostId);
    if (cached && cached.connection === connection) {
      return cached.client;
    }
    const client = buildClient(connection);
    clients.set(connection.hostId, { connection, client });
    return client;
  };

  const pendingForHost = (hostId: string): number => {
    const tool = manager
      .pendingApprovals()
      .filter((item) => item.hostId === hostId).length;
    const actions = manager
      .pendingActionApprovals()
      .filter((item) => item.hostId === hostId).length;
    return tool + actions;
  };

  const adapter: AppHostManager = {
    hosts: (): HostSwitcherHost[] =>
      manager.hosts().map((connection) => ({
        hostId: connection.hostId,
        displayName:
          connection.descriptor?.display_name ??
          connection.summary?.display_name ??
          connection.hostId,
        kind:
          connection.summary ||
          connection.descriptor?.kind === "remote_headless"
            ? "remote_headless"
            : "local_embedded",
        status: switcherStatus(connection.status),
        rttMs: connection.rttMs,
        pendingApprovals: pendingForHost(connection.hostId),
        enabled: connection.summary?.enabled ?? true,
      })),
    totalPendingApprovals: () => manager.totalPendingApprovals(),
    onUpdate: (listener) => manager.onUpdate(listener),
    activeHostId: () => manager.activeHostId,
    selectHost: (hostId) => {
      manager.select(hostId);
    },
    pendingApprovals: () => manager.pendingApprovals(),
    respondApproval: (hostId, threadId, approvalId, decision) =>
      manager.get(hostId)?.rpc.respondApproval(threadId, approvalId, decision),
  };

  await manager.start();
  manager.onUpdate(syncClients);
  syncClients();

  createRoot(container).render(
    <StrictMode>
      <AppProviders>
        <Workbench manager={manager} clientFor={clientFor} adapter={adapter} />
      </AppProviders>
    </StrictMode>,
  );
}

void bootstrap();
