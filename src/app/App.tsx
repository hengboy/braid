import {
  type BraidStoreApi,
  type FollowUpBehavior,
  type HostState,
  projectKeys,
  threadKeys,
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
  ThreadSubscribeResult,
  Turn,
  TurnHotSnapshot,
} from "@braid/protocol-ts";
import { useQuery, useQueryClient } from "@tanstack/react-query";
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
  /** Re-establishes the RPC session, honouring a freshly set session cookie. */
  reconnect?: () => Promise<unknown>;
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

function asRecord(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

/** Recognizes a subscribe response so a client may hand back the snapshot. */
function isThreadSubscribeResult(
  value: unknown,
): value is ThreadSubscribeResult {
  const record = asRecord(value);
  const thread = asRecord(record?.thread);
  return Boolean(
    record &&
      thread &&
      typeof thread.thread_id === "string" &&
      Array.isArray(record.turns),
  );
}

/**
 * Reads the thread a `thread_create` command returned. The host answers with
 * the committed row, either directly under `data` or nested as `data.thread`.
 */
function createdThreadFromCommand(result: unknown): Thread | null {
  const data = asRecord(asRecord(result)?.data);
  for (const candidate of [data, asRecord(data?.thread)]) {
    if (candidate && typeof candidate.thread_id === "string") {
      return candidate as unknown as Thread;
    }
  }
  return null;
}

/**
 * Root workbench. It subscribes to the shared client store through
 * `useSyncExternalStore`, loads the REST projections through TanStack Query,
 * and wires RPC commands, thread subscriptions and committed event
 * application. Query results are invalidated only after a mutation, never for
 * streaming deltas, which arrive over the event stream instead.
 */
export function App({ client }: AppProps) {
  const state = useSyncExternalStore(
    client.store.subscribe,
    client.store.getState,
    client.store.getState,
  );
  const queryClient = useQueryClient();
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

  const selectedProjectId =
    explicitProjectId &&
    projects.some((project) => project.project_id === explicitProjectId)
      ? explicitProjectId
      : (projects[0]?.project_id ??
        (explicitThreadId
          ? (threads.find((thread) => thread.thread_id === explicitThreadId)
              ?.project_id ?? null)
          : (threads[0]?.project_id ?? null)));
  const projectThreads = selectedProjectId
    ? threads.filter((thread) => thread.project_id === selectedProjectId)
    : threads;

  const selectedThreadId =
    explicitThreadId &&
    projectThreads.some((thread) => thread.thread_id === explicitThreadId)
      ? explicitThreadId
      : (projectThreads[0]?.thread_id ?? null);

  const selectedThread = useMemo(
    () =>
      projectThreads.find((thread) => thread.thread_id === selectedThreadId),
    [projectThreads, selectedThreadId],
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

  const projectsQuery = useQuery({
    queryKey: projectKeys.list(client.hostId).queryKey,
    queryFn: () => client.http.listProjects(),
  });
  const threadsQuery = useQuery({
    queryKey: threadKeys.list(client.hostId, selectedProjectId ?? "").queryKey,
    queryFn: () => client.http.listThreads(selectedProjectId ?? ""),
    enabled: selectedProjectId !== null,
  });

  useEffect(() => {
    if (projectsQuery.data) {
      client.store.setProjects(client.hostId, projectsQuery.data);
    }
  }, [client, projectsQuery.data]);

  useEffect(() => {
    if (selectedProjectId && threadsQuery.data) {
      client.store.setThreads(
        client.hostId,
        selectedProjectId,
        threadsQuery.data,
      );
    }
  }, [client, selectedProjectId, threadsQuery.data]);

  useEffect(() => {
    if (!selectedThreadId) {
      return;
    }
    let active = true;
    void client
      .subscribeThread(selectedThreadId)
      .then((result) => {
        // A client may apply the authoritative subscription snapshot itself or
        // return it; applying it here keeps both shapes consistent.
        if (active && isThreadSubscribeResult(result)) {
          client.store.applySnapshot(client.hostId, selectedThreadId, result);
        }
      })
      .catch(() => {
        // Reconnect and resync handling belongs to the RPC client.
      });
    return () => {
      active = false;
    };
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
    // A fresh project has no cached thread page, so the selected-project query
    // loads the committed rows once the new id becomes the active key.
    await queryClient.prefetchQuery({
      queryKey: threadKeys.list(client.hostId, created.project_id).queryKey,
      queryFn: () => client.http.listThreads(created.project_id),
    });
  };

  const newThread = async () => {
    if (!selectedProjectId) {
      return;
    }
    const provider =
      descriptor?.available_providers.find(
        (candidate) => candidate.health.status === "ready",
      ) ?? descriptor?.available_providers[0];
    const model = provider?.models[0];
    let result: unknown;
    try {
      result = await client.submit({
        method: "thread_create",
        project_id: selectedProjectId,
        provider: provider?.provider_id ?? "codex",
        model: model?.model_id ?? "",
        reasoning_effort: model?.default_reasoning_effort ?? null,
        permission_mode: "supervised",
        interaction_mode: "normal",
        command_id: nextCommandId(),
      });
    } catch {
      // Command failures surface as host events; keep the composer usable.
      return;
    }
    const created = createdThreadFromCommand(result);
    if (!created) {
      return;
    }
    const current = client.store.getState().hosts[client.hostId]?.threads ?? [];
    if (!current.some((thread) => thread.thread_id === created.thread_id)) {
      client.store.setThreads(client.hostId, selectedProjectId, [
        ...current,
        created,
      ]);
    }
    setExplicitThreadId(created.thread_id);
    // `thread_created` is committed to the new thread's own stream, which this
    // client subscribes to only after selecting the thread. Merging the command
    // result shows the row now, and this mutation refresh reconciles it with the
    // committed projection.
    await queryClient.invalidateQueries({
      queryKey: threadKeys.list(client.hostId, selectedProjectId).queryKey,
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

  const changeFollowUpBehavior = (behavior: FollowUpBehavior) => {
    client.store.setFollowUpBehavior(behavior);
  };

  const pair = async (pairingCode: string) => {
    const response = await client.http.pair({
      pairing_code: pairingCode,
      device_name: "browser",
    });
    if (!response.token_id) {
      throw new Error("pairing response did not include a token id");
    }
    // The session cookie is HttpOnly; reconnecting is what authenticates the
    // WebSocket, and the project query then hydrates the host descriptor.
    setPaired(true);
    try {
      await client.reconnect?.();
    } catch {
      // The RPC client keeps retrying on its own; pairing already succeeded.
    }
    await queryClient.invalidateQueries({
      queryKey: projectKeys.all(client.hostId),
    });
  };

  return (
    <div className="flex h-screen flex-col bg-background text-foreground">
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
          onFollowUpChange={changeFollowUpBehavior}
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
