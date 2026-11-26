import { createBraidStore, HttpClient, RpcClient } from "@braid/client-runtime";
import type { EventEnvelope } from "@braid/protocol-ts";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App, type BraidClient } from "./app/App";
import { AppProviders } from "./app/providers";
import { getPlatform } from "./platform";
import "./index.css";

const HOST_ID = "local";

async function bootstrap(): Promise<void> {
  const container = document.getElementById("root");
  if (!container) {
    throw new Error("missing #root mount point");
  }

  const platform = await getPlatform();
  const endpoint = await platform.getLocalHostEndpoint();
  const store = createBraidStore();
  const http = new HttpClient({
    baseUrl: endpoint.base_url,
    token: endpoint.token,
  });
  const rpc = new RpcClient({
    hostId: HOST_ID,
    url: endpoint.ws_url,
    token: endpoint.token,
  });

  const client: BraidClient = {
    hostId: HOST_ID,
    store,
    submit: (command) => {
      const { method, command_id: commandId, ...params } = command;
      return rpc.request(
        String(method),
        params,
        typeof commandId === "string" ? commandId : undefined,
      );
    },
    subscribeThread: (threadId) =>
      rpc.subscribeThread(
        threadId,
        store.getState().hosts[HOST_ID]?.lastSeqByThread[threadId] ?? 0,
      ),
    http,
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
    store.setHostDescriptor(HOST_ID, descriptor);
    const projects = await http.listProjects();
    store.setProjects(HOST_ID, projects);
  } catch {
    // A browser without a session keeps the pairing dialog visible.
  }
}

void bootstrap();
