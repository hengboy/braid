import type {
  BraidStoreApi,
  FollowUpBehavior,
  HostState,
} from "@braid/client-runtime";
import type {
  CreateProjectRequest,
  EventEnvelope,
  HealthResponse,
  HostDescriptor,
  PairRequest,
  PairResponse,
  Project,
  Thread,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { HostHeader } from "../features/host-status/HostHeader";
import { PairDialog } from "../features/pairing/PairDialog";
import { ProjectSidebar } from "../features/projects/ProjectSidebar";
import type { ComposerDraft } from "../features/thread/Composer";
import { ThreadWorkspace } from "../features/thread/ThreadWorkspace";
import { platformMode } from "../platform";

export type AppHttp = {
  health: () => Promise<HealthResponse>;
  listProjects: () => Promise<Project[]>;
  createProject: (request: CreateProjectRequest) => Promise<Project>;
  listThreads: (projectId: string) => Promise<Thread[]>;
  listTurns: (threadId: string) => Promise<Turn[]>;
  getBlob: (sha256: string) => Promise<Blob>;
  pair: (request: PairRequest) => Promise<PairResponse>;
};

/** Structural client contract the workbench drives. */
export type BraidClient = {
  hostId: string;
  store: BraidStoreApi;
  submit: (command: Record<string, unknown>) => Promise<unknown>;
  subscribeThread: (threadId: string) => Promise<unknown>;
  http: AppHttp;
  onEvent?: (listener: (envelope: EventEnvelope) => void) => () => void;
};

export type AppProps = {
  client: BraidClient;
};

let commandCounter = 0;

function nextCommandId(): string {
  commandCounter += 1;
  return `cmd-${Date.now()}-${commandCounter}`;
}

const ACTIVE_STATUSES = new Set<Turn["status"]>([
  "preparing",
  "running",
  "waiting_approval",
]);

/**
 * Root workbench. It subscribes to the shared client store through
 * `useSyncExternalStore`, loads the REST projections once per host, and wires
 * RPC commands, thread subscriptions and committed event application.
 */
export function App({ client }: AppProps) {
  const state = useSyncExternalStore(
    client.store.subscribe,
    client.store.getState,
    client.store.getState,
  );
  const host: HostState | undefined = state.hosts[client.hostId];
  const descriptor: HostDescriptor | undefined = host?.descriptor;
  const projects = host?.projects ?? [];
  const threads = host?.threads ?? [];
  const followUpBehavior: FollowUpBehavior = state.followUpBehavior;

  const [explicitThreadId, setExplicitThreadId] = useState<string | null>(null);
  const [explicitProjectId, setExplicitProjectId] = useState<string | null>(
    null,
  );
  const [paired, setPaired] = useState(false);

  const selectedThreadId =
    explicitThreadId &&
    threads.some((thread) => thread.thread_id === explicitThreadId)
      ? explicitThreadId
      : (threads[0]?.thread_id ?? null);
  const selectedProjectId =
    (explicitProjectId &&
    projects.some((project) => project.project_id === explicitProjectId)
      ? explicitProjectId
      : projects[0]?.project_id) ??
    (selectedThreadId
      ? (threads.find((thread) => thread.thread_id === selectedThreadId)
          ?.project_id ?? null)
      : null);

  const selectedThread = useMemo(
    () => threads.find((thread) => thread.thread_id === selectedThreadId),
    [threads, selectedThreadId],
  );
  const turns = selectedThreadId
    ? (host?.turnsByThread[selectedThreadId] ?? [])
    : [];
  const queuedTurns = selectedThreadId
    ? (host?.queuedTurns[selectedThreadId] ?? [])
    : [];
  const approvals = selectedThreadId
    ? (host?.approvalsByThread[selectedThreadId] ?? []).filter(
        (approval) => approval.status === "pending",
      )
    : [];
  const hot: TurnHotSnapshot | undefined = selectedThreadId
    ? host?.hotByThread[selectedThreadId]
    : undefined;
  const activeTurn =
    turns.find((turn) => ACTIVE_STATUSES.has(turn.status)) ?? undefined;

  useEffect(() => {
    let cancelled = false;
    void client.http
      .listProjects()
      .then((loaded) => {
        if (!cancelled) {
          client.store.setProjects(client.hostId, loaded);
        }
      })
      .catch(() => {
        // A host that cannot answer yet keeps its last known projects.
      });
    void client.http.health().catch(() => {
      // Health is advisory; connection state arrives through the RPC client.
    });
    return () => {
      cancelled = true;
    };
  }, [client]);

  useEffect(() => {
    if (!selectedThreadId) {
      return;
    }
    void client.subscribeThread(selectedThreadId).catch(() => {
      // Reconnect handling belongs to the RPC client.
    });
  }, [client, selectedThreadId]);

  useEffect(() => {
    if (!client.onEvent) {
      return;
    }
    return client.onEvent((envelope) => {
      client.store.applyEvent(client.hostId, envelope);
    });
  }, [client]);

  const runCommand = (command: Record<string, unknown>) => {
    void client
      .submit({ ...command, command_id: nextCommandId() })
      .catch(() => {
        // Command failures surface as host events; keep the composer usable.
      });
  };

  const createProject = async (request: CreateProjectRequest) => {
    const created = await client.http.createProject(request);
    const current =
      client.store.getState().hosts[client.hostId]?.projects ?? [];
    if (!current.some((project) => project.project_id === created.project_id)) {
      client.store.setProjects(client.hostId, [...current, created]);
    }
    setExplicitProjectId(created.project_id);
  };

  const newThread = () => {
    if (!selectedProjectId) {
      return;
    }
    const provider =
      descriptor?.available_providers.find(
        (candidate) => candidate.health.status === "ready",
      ) ?? descriptor?.available_providers[0];
    const model = provider?.models[0];
    runCommand({
      method: "thread_create",
      project_id: selectedProjectId,
      provider: provider?.provider_id ?? "codex",
      model: model?.model_id ?? "",
      reasoning_effort: model?.default_reasoning_effort ?? null,
      permission_mode: "supervised",
      interaction_mode: "normal",
    });
  };

  const submitMessage = (draft: ComposerDraft) => {
    if (!selectedThread) {
      return;
    }
    runCommand({
      method: "message_submit",
      thread_id: selectedThread.thread_id,
      message: { text: draft.text, attachments: [] },
      dispatch_mode: draft.dispatchMode,
      delivery_intent: draft.deliveryIntent,
      interaction_mode: draft.interactionMode,
      permission_mode: draft.permissionMode,
      provider: draft.provider,
      model: draft.model,
      reasoning_effort: draft.reasoningEffort,
    });
  };

  const pair = async (pairingCode: string) => {
    const response = await client.http.pair({
      pairing_code: pairingCode,
      device_name: "browser",
    });
    // The session cookie is HttpOnly; the token is never persisted here.
    if (response.token_id) {
      setPaired(true);
    }
  };

  return (
    <div className="flex h-screen flex-col bg-zinc-50 text-zinc-900">
      <HostHeader descriptor={descriptor} />
      <div className="flex min-h-0 flex-1">
        <ProjectSidebar
          projects={projects}
          selectedProjectId={selectedProjectId}
          onSelectProject={setExplicitProjectId}
          onCreateProject={createProject}
          mode={platformMode}
        />
        <ThreadWorkspace
          descriptor={descriptor}
          threads={threads}
          selectedThreadId={selectedThreadId}
          onSelectThread={setExplicitThreadId}
          selectedProjectId={selectedProjectId}
          onNewThread={newThread}
          thread={selectedThread}
          turns={turns}
          queuedTurns={queuedTurns}
          approvals={approvals}
          hot={hot}
          activeTurn={activeTurn}
          followUpBehavior={followUpBehavior}
          onComposerSubmit={submitMessage}
          onCommand={runCommand}
          onGetBlob={(sha256) => client.http.getBlob(sha256)}
        />
      </div>
      <PairDialog
        open={platformMode === "web" && !descriptor && !paired}
        onPair={pair}
      />
    </div>
  );
}
