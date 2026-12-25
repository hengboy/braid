import {
  NO_PROJECT_ID,
  projectKeys,
  threadKeys,
  workspaceKeys,
} from "@braid/client-runtime";
import type {
  EventEnvelope,
  Project,
  Thread,
  Workspace,
} from "@braid/protocol-ts";
import type { QueryClient, QueryKey } from "@tanstack/react-query";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo } from "react";
import { groupThreadsByProject } from "../features/thread/thread-sections";

type ProjectionClient = {
  hostId: string;
  store: {
    getState: () => {
      hosts: Record<
        string,
        {
          threads?: Thread[];
          workspacesByProject?: Record<string, Workspace[]>;
        }
      >;
    };
    setProjects: (hostId: string, projects: Project[]) => void;
    setThreads: (hostId: string, projectId: string, rows: Thread[]) => void;
    applyEvent: (hostId: string, envelope: EventEnvelope) => void;
  };
  http: {
    listProjects: () => Promise<Project[]>;
    listThreads: (projectId: string) => Promise<Thread[]>;
    listArchivedThreads?: () => Promise<Thread[]>;
    getNoProject?: () => Promise<Project | null>;
    listWorkspaces?: (projectId: string) => Promise<Workspace[]>;
  };
};

export type HostProjections = {
  projectsQuery: {
    data?: Project[];
    isPending: boolean;
    isError: boolean;
  };
  threadsQuery: { data?: Array<readonly [string, Thread[]]> };
  noProjectKey: QueryKey;
  noProjectProject: Project | null;
  archivedThreads: Thread[] | undefined;
  sidebarArchivedThreads: Thread[] | undefined;
  sidebarStoredArchivedThreads: Thread[];
  knownProjects: Project[];
  sidebarProjects: Project[];
  threadsByProject: Record<string, Thread[]>;
  sidebarThreadsByProject: Record<string, Thread[]>;
};

/**
 * Loads the host's project, thread, archive and hidden-space projections and
 * derives the lists the sidebar renders. Every read merges into the shared
 * store through the same committed row shape, so a live event and a refetch
 * always agree.
 */
export function useHostProjections(input: {
  client: ProjectionClient;
  queryClient: QueryClient;
  projects: Project[];
  threads: Thread[];
  archivedRows: Thread[];
  filterProjectIds: string[];
}): HostProjections {
  const {
    archivedRows,
    client,
    filterProjectIds,
    projects,
    queryClient,
    threads,
  } = input;

  const threadsQueryKey = [...threadKeys.all(client.hostId), "composite"];
  const projectsQuery = useQuery({
    queryKey: projectKeys.list(client.hostId).queryKey,
    queryFn: async () => {
      const rows = await client.http.listProjects();
      // Hydrate every project's conversations with the same read so the
      // grouped sidebar and the selected thread paint without a second round.
      const lists = await Promise.all(
        rows.map((project) => client.http.listThreads(project.project_id)),
      );
      const entries = rows.map(
        (project, index) => [project.project_id, lists[index]] as const,
      );
      for (const [projectId, projectRows] of entries) {
        const current = (
          client.store.getState().hosts[client.hostId]?.threads ?? []
        ).filter((thread) => thread.project_id === projectId);
        if (projectRows.length > 0 || current.length === 0) {
          client.store.setThreads(client.hostId, projectId, projectRows);
        }
      }
      queryClient.setQueryData(threadsQueryKey, entries);
      return rows;
    },
  });
  // One composite read covers every project, and its key stays under the
  // host's thread prefix so a single invalidation refreshes all projects.
  const threadsQuery = useQuery({
    queryKey: threadsQueryKey,
    queryFn: async () => {
      const rows = projectsQuery.data ?? [];
      const lists = await Promise.all(
        rows.map((project) => client.http.listThreads(project.project_id)),
      );
      return rows.map(
        (project, index) => [project.project_id, lists[index]] as const,
      );
    },
    enabled: (projectsQuery.data?.length ?? 0) > 0,
    staleTime: Number.POSITIVE_INFINITY,
  });

  // The hidden "No Project" space is loaded through its own query and kept out
  // of the visible project list; its threads merge into the store like any
  // other project so selection and grouping stay consistent.
  const noProjectKey = projectKeys.noProject(client.hostId).queryKey;
  const noProjectQuery = useQuery({
    queryKey: noProjectKey,
    queryFn: async () => client.http.getNoProject?.() ?? null,
    staleTime: Number.POSITIVE_INFINITY,
  });
  const noProjectProject = noProjectQuery.data ?? null;
  const noProjectThreadsQuery = useQuery({
    queryKey: threadKeys.list(client.hostId, NO_PROJECT_ID).queryKey,
    queryFn: async () => {
      try {
        return await client.http.listThreads(NO_PROJECT_ID);
      } catch {
        return [] as Thread[];
      }
    },
    enabled: noProjectProject !== null,
    staleTime: Number.POSITIVE_INFINITY,
  });

  // Archived threads are one host-wide projection: they include rows from every
  // project and the hidden scratch space, so they never join a project group.
  const archiveEnabled = Boolean(client.http.listArchivedThreads);
  const archivedThreadsQuery = useQuery({
    queryKey: threadKeys.archived(client.hostId).queryKey,
    queryFn: async () => {
      const rows = (await client.http.listArchivedThreads?.()) ?? [];
      // Merge the host projection through the same committed row shape so the
      // archive slice survives later project and thread refetches.
      for (const thread of rows) {
        client.store.applyEvent(client.hostId, {
          seq: 0,
          stream_id: `thread:${thread.thread_id}`,
          event: { type: "thread_updated", thread },
        });
      }
      return rows;
    },
    enabled: archiveEnabled,
    staleTime: Number.POSITIVE_INFINITY,
  });
  // A store row is already committed when it reaches the sidebar, so it paints
  // before the archive route answers; an empty answer still opens the group.
  const archivedThreads =
    archiveEnabled && (archivedRows.length > 0 || archivedThreadsQuery.data)
      ? archivedRows
      : undefined;
  // The project filter narrows only the live stored archive projection
  // (`archivedRows`, surfaced as `archivedThreads`), never a one-time route
  // snapshot. `undefined` stays reserved for an absent archive route so the
  // sidebar keeps its stored fallback and neutral label.
  const archivedFilter = useMemo(
    () => (filterProjectIds.length > 0 ? new Set(filterProjectIds) : null),
    [filterProjectIds],
  );
  const sidebarArchivedThreads = useMemo(() => {
    if (archivedThreads === undefined || archivedFilter === null) {
      return archivedThreads;
    }
    return archivedThreads.filter((row) => archivedFilter.has(row.project_id));
  }, [archivedFilter, archivedThreads]);
  const sidebarStoredArchivedThreads = useMemo(
    () =>
      archivedFilter
        ? archivedRows.filter((row) => archivedFilter.has(row.project_id))
        : archivedRows,
    [archivedFilter, archivedRows],
  );

  const knownProjects =
    projects.length > 0 ? projects : (projectsQuery.data ?? []);
  const sidebarProjects = useMemo(
    () =>
      filterProjectIds.length > 0
        ? knownProjects.filter((project) =>
            filterProjectIds.includes(project.project_id),
          )
        : knownProjects,
    [filterProjectIds, knownProjects],
  );
  // The filter narrows only what the sidebar renders; the workspace keeps its
  // complete project projection so selection and review are unaffected.
  const sidebarThreadsByProject = useMemo(() => {
    const allowed =
      filterProjectIds.length > 0 ? new Set(filterProjectIds) : null;
    return groupThreadsByProject(
      allowed
        ? threads.filter((thread) => allowed.has(thread.project_id))
        : threads,
    );
  }, [filterProjectIds, threads]);
  // Every project's threads live in the store so the grouped sidebar can show
  // accurate counts and nested lists without a per-project selection query.
  const threadsByProject = useMemo(
    () => groupThreadsByProject(threads),
    [threads],
  );

  useEffect(() => {
    if (projectsQuery.data) {
      client.store.setProjects(client.hostId, projectsQuery.data);
    }
  }, [client, projectsQuery.data]);

  useEffect(() => {
    const rows = threadsQuery.data;
    if (!rows) {
      return;
    }
    for (const [projectId, projectRows] of rows) {
      const current = (
        client.store.getState().hosts[client.hostId]?.threads ?? []
      ).filter((thread) => thread.project_id === projectId);
      if (projectRows.length > 0 || current.length === 0) {
        client.store.setThreads(client.hostId, projectId, projectRows);
      }
    }
  }, [client, threadsQuery.data]);

  useEffect(() => {
    const rows = noProjectThreadsQuery.data;
    if (!rows) {
      return;
    }
    const current = (
      client.store.getState().hosts[client.hostId]?.threads ?? []
    ).filter((thread) => thread.project_id === NO_PROJECT_ID);
    if (rows.length > 0 || current.length === 0) {
      client.store.setThreads(client.hostId, NO_PROJECT_ID, rows);
    }
  }, [client, noProjectThreadsQuery.data]);

  return {
    projectsQuery,
    threadsQuery,
    noProjectKey,
    noProjectProject,
    archivedThreads,
    sidebarArchivedThreads,
    sidebarStoredArchivedThreads,
    knownProjects,
    sidebarProjects,
    threadsByProject,
    sidebarThreadsByProject,
  };
}

/** Sidebar-wide workspace rows for every project plus the hidden space. */
export function useSidebarWorkspaces(input: {
  client: ProjectionClient;
  projects: Project[];
  noProjectProject: Project | null;
}): Workspace[] {
  const { client, noProjectProject, projects } = input;
  const sidebarWorkspaceProjectIds = useMemo(() => {
    const ids = projects.map((project) => project.project_id);
    if (noProjectProject && !ids.includes(NO_PROJECT_ID)) {
      ids.push(NO_PROJECT_ID);
    }
    return ids;
  }, [noProjectProject, projects]);
  const projectIdsKey = useMemo(
    () => sidebarWorkspaceProjectIds.join(","),
    [sidebarWorkspaceProjectIds],
  );
  const sidebarWorkspacesQuery = useQuery({
    queryKey: workspaceKeys.sidebar(client.hostId, projectIdsKey),
    queryFn: async () => {
      if (!client.http.listWorkspaces) {
        return [] as Workspace[];
      }
      const lists = await Promise.all(
        sidebarWorkspaceProjectIds.map((projectId) =>
          client.http
            .listWorkspaces?.(projectId)
            .catch(() => [] as Workspace[]),
        ),
      );
      return lists.flatMap((rows) => rows ?? []);
    },
    enabled:
      sidebarWorkspaceProjectIds.length > 0 &&
      Boolean(client.http.listWorkspaces),
  });
  return sidebarWorkspacesQuery.data ?? [];
}

/** Placeholder workspace for a thread whose workspace row is not loaded yet. */
export function placeholderWorkspace(
  thread: Thread,
  projectId: string,
): Workspace {
  return {
    workspace_id: thread.workspace_id,
    project_id: projectId,
    kind: "unknown",
    status: "active",
    branch_name: "",
    worktree_path: "",
    created_at: 0,
    updated_at: 0,
  };
}
