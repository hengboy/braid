import { createBraidStore, HttpClient, RpcClient } from "@braid/client-runtime";
import type { EventEnvelope, ThreadSubscribeResult } from "@braid/protocol-ts";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App, type BraidClient } from "./app/App";
import { AppProviders } from "./app/providers";
import { getPlatform } from "./platform";
import "./index.css";

async function bootstrap(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) {
    throw new Error("missing #root mount point");
  }

  const platform = await getPlatform();
  const endpoint = await platform.getLocalHostEndpoint();
  const hostId = endpoint.host_id ?? "local";
  const store = createBraidStore();
  const http = new HttpClient({
    baseUrl: endpoint.base_url,
    token: endpoint.token,
  });
  /** Thread the workbench currently shows, re-subscribed after a reconnect. */
  let activeThreadId: string | null = null;
  let resubscribeActiveThread: (() => void) | null = null;
  const rpc = new RpcClient({
    hostId,
    url: endpoint.ws_url,
    token: endpoint.token,
    onReconnect: () => {
      resubscribeActiveThread?.();
    },
  });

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
      // `thread_subscribe` answers with the authoritative snapshot; applying it
      // keeps a reloaded or switched thread aligned with the host.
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
    wsUrl: endpoint.ws_url,
    baseUrl: endpoint.base_url,
    // `/ws/pty` authenticates with the same device token as `/ws/rpc`, sent as
    // the `auth.<token>` subprotocol instead of the JSON-RPC handshake.
    ptyToken: endpoint.token,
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

  resubscribeActiveThread = () => {
    if (activeThreadId) {
      void client.subscribeThread(activeThreadId).catch(() => {
        // A reconnect that fails again is retried by the RPC client.
      });
    }
  };

  store.onResync((_hostId, threadId) => {
    void client.subscribeThread(threadId);
  });

  createRoot(container).render(
    <StrictMode>
      <AppProviders>
        <App client={client} />
      </AppProviders>
    </StrictMode>,
  );

  try {
    const descriptor = await rpc.connect();
    store.setHostDescriptor(hostId, descriptor);
    store.setProjects(hostId, await http.listProjects());
  } catch {
    // A browser without a session keeps the pairing dialog visible.
  }
}

void bootstrap();
