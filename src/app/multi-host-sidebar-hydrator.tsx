import type { BraidStoreApi } from "@braid/client-runtime";
import type { Project, Thread, Workspace } from "@braid/protocol-ts";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useRef } from "react";
import type { HostConnectionStatus } from "../features/hosts";
import { useBraidSlice } from "./use-braid-slice";
import {
  useHostProjections,
  useSidebarWorkspaces,
} from "./use-host-projections";

const EMPTY_PROJECTS: Project[] = [];
const EMPTY_THREADS: Thread[] = [];
const EMPTY_ARCHIVED_THREADS: Record<string, Thread> = {};

/** Structural client contract the sidebar hydrator needs from a pooled host. */
export type SidebarHydrationClient = {
  hostId: string;
  store: BraidStoreApi;
  http: {
    listProjects: () => Promise<Project[]>;
    listThreads: (projectId: string) => Promise<Thread[]>;
    listArchivedThreads?: () => Promise<Thread[]>;
    getNoProject?: () => Promise<Project | null>;
    listWorkspaces?: (projectId: string) => Promise<Workspace[]>;
  };
};

export type MultiHostSidebarHydratorProps = {
  clients: readonly SidebarHydrationClient[];
  activeHostId: string;
  /** Connection state per host, so a reconnecting host refetches its caches. */
  statusByHostId?: Readonly<Record<string, HostConnectionStatus | undefined>>;
};

/**
 * Hydrates the sidebar projections of every pooled host that is not currently
 * active. The active host is left to the workbench, so mounting this beside it
 * never duplicates the active host's queries. Each host keeps its own headless
 * child so its hooks have a stable identity keyed by host id.
 */
export function MultiHostSidebarHydrator({
  clients,
  activeHostId,
  statusByHostId,
}: MultiHostSidebarHydratorProps) {
  return (
    <>
      {clients
        .filter((client) => client.hostId !== activeHostId)
        .map((client) => (
          <HostSidebarHydrator
            key={client.hostId}
            client={client}
            status={statusByHostId?.[client.hostId]}
          />
        ))}
    </>
  );
}

function HostSidebarHydrator({
  client,
  status,
}: {
  client: SidebarHydrationClient;
  status?: HostConnectionStatus;
}) {
  const queryClient = useQueryClient();
  const hostId = client.hostId;
  // A failed first read stays cached while the host is offline; when the host
  // later reaches connected, every host-scoped query is invalidated so the
  // sidebar projections refill. Mounting already connected is not a transition
  // and leaves the initial queries alone.
  const previousStatusRef = useRef<HostConnectionStatus | undefined>(status);
  useEffect(() => {
    const previousStatus = previousStatusRef.current;
    previousStatusRef.current = status;
    if (status !== "connected" || previousStatus === "connected") {
      return;
    }
    void queryClient.invalidateQueries({
      predicate: (query) => query.queryKey[0] === hostId,
    });
  }, [hostId, queryClient, status]);
  const projects = useBraidSlice(
    client.store,
    (state) => state.hosts[hostId]?.projects ?? EMPTY_PROJECTS,
  );
  const hostThreads = useBraidSlice(
    client.store,
    (state) => state.hosts[hostId]?.threads ?? EMPTY_THREADS,
  );
  const archivedThreads = useBraidSlice(
    client.store,
    (state) => state.hosts[hostId]?.archivedThreads ?? EMPTY_ARCHIVED_THREADS,
  );
  const threads = useMemo(
    () =>
      hostThreads.filter(
        (thread) =>
          thread.archived_at === null || thread.archived_at === undefined,
      ),
    [hostThreads],
  );
  const archivedRows = useMemo(
    () => Object.values(archivedThreads),
    [archivedThreads],
  );
  const { noProjectProject } = useHostProjections({
    client,
    queryClient,
    projects,
    threads,
    archivedRows,
    filterProjectIds: [],
  });
  const sidebarWorkspaces = useSidebarWorkspaces({
    client,
    projects,
    noProjectProject,
  });
  useEffect(() => {
    for (const workspace of sidebarWorkspaces) {
      client.store.applyEvent(hostId, {
        seq: 0,
        stream_id: `workspace:${workspace.workspace_id}`,
        event: { type: "workspace_updated", workspace },
      });
    }
  }, [client, hostId, sidebarWorkspaces]);
  return null;
}
