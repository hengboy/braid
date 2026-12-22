import {
  type BraidStoreApi,
  createBraidStore,
  NO_PROJECT_ID,
} from "@braid/client-runtime";
import type { Project, Thread, Workspace } from "@braid/protocol-ts";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import {
  MultiHostSidebarHydrator,
  type SidebarHydrationClient,
} from "../app/multi-host-sidebar-hydrator";

function project(projectId: string, name: string): Project {
  return {
    project_id: projectId,
    name,
    root_path: `/work/${projectId}`,
    default_branch: "main",
    created_at: 1,
    updated_at: 1,
  };
}

function thread(
  overrides: Partial<Thread> & { thread_id: string; project_id: string },
): Thread {
  return {
    workspace_id: `ws-${overrides.thread_id}`,
    title: `Thread ${overrides.thread_id}`,
    status: "idle",
    provider: "codex",
    provider_session_id: null,
    model: "codex-model-1",
    reasoning_effort: "medium",
    permission_mode: "supervised",
    interaction_mode: "normal",
    queue_held: false,
    last_event_seq: 0,
    updated_at: 1,
    queued_count: 0,
    ...overrides,
  };
}

function workspace(workspaceId: string, projectId: string): Workspace {
  return {
    workspace_id: workspaceId,
    project_id: projectId,
    kind: "worktree",
    status: "active",
    branch_name: `braid/${workspaceId}`,
    worktree_path: `/worktrees/${workspaceId}`,
    created_at: 1,
    updated_at: 1,
  };
}

function createHost(
  store: BraidStoreApi,
  hostId: string,
  input: {
    projects: Project[];
    threadsByProject: Record<string, Thread[]>;
    noProject?: Project | null;
    archivedThreads?: Thread[];
    workspacesByProject?: Record<string, Workspace[]>;
  },
) {
  const listProjects = vi.fn(async () => input.projects);
  const listThreads = vi.fn(
    async (projectId: string) => input.threadsByProject[projectId] ?? [],
  );
  const listArchivedThreads = vi.fn(async () => input.archivedThreads ?? []);
  const getNoProject = vi.fn(async () => input.noProject ?? null);
  const listWorkspaces = vi.fn(
    async (projectId: string) => input.workspacesByProject?.[projectId] ?? [],
  );
  const client: SidebarHydrationClient = {
    hostId,
    store,
    http: {
      listProjects,
      listThreads,
      listArchivedThreads,
      getNoProject,
      listWorkspaces,
    },
  };
  return {
    client,
    http: {
      listProjects,
      listThreads,
      listArchivedThreads,
      getNoProject,
      listWorkspaces,
    },
  };
}

function newQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        retry: false,
        refetchOnWindowFocus: false,
        staleTime: Number.POSITIVE_INFINITY,
      },
    },
  });
}

describe("MultiHostSidebarHydrator", () => {
  it("hydrates projects, all threads, archive and workspaces for the non-active host only", async () => {
    const store = createBraidStore();
    const local = createHost(store, "local-host", {
      projects: [project("local-p", "Local")],
      threadsByProject: {
        "local-p": [thread({ thread_id: "local-t", project_id: "local-p" })],
      },
      workspacesByProject: {
        "local-p": [workspace("ws-local", "local-p")],
      },
    });
    const remote = createHost(store, "remote-host", {
      projects: [project("remote-p1", "One"), project("remote-p2", "Two")],
      threadsByProject: {
        "remote-p1": [
          thread({ thread_id: "r-t1", project_id: "remote-p1" }),
          thread({ thread_id: "r-t2", project_id: "remote-p1" }),
        ],
        "remote-p2": [thread({ thread_id: "r-t3", project_id: "remote-p2" })],
        [NO_PROJECT_ID]: [
          thread({ thread_id: "r-np", project_id: NO_PROJECT_ID }),
        ],
      },
      noProject: project(NO_PROJECT_ID, "No Project"),
      archivedThreads: [
        thread({
          thread_id: "r-archived",
          project_id: "remote-p1",
          archived_at: 2,
        }),
      ],
      workspacesByProject: {
        "remote-p1": [workspace("ws-p1", "remote-p1")],
        "remote-p2": [workspace("ws-p2", "remote-p2")],
        [NO_PROJECT_ID]: [workspace("ws-np", NO_PROJECT_ID)],
      },
    });
    const queryClient = newQueryClient();
    render(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator
          clients={[local.client, remote.client]}
          activeHostId="local-host"
        />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      const host = store.getState().hosts["remote-host"];
      expect(host?.projects.map((row) => row.project_id)).toEqual([
        "remote-p1",
        "remote-p2",
      ]);
      expect(host?.threads.map((row) => row.thread_id).sort()).toEqual([
        "r-np",
        "r-t1",
        "r-t2",
        "r-t3",
      ]);
      expect(Object.keys(host?.archivedThreads ?? {})).toEqual(["r-archived"]);
      expect(
        Object.fromEntries(
          Object.entries(host?.workspacesByProject ?? {}).map(
            ([projectId, rows]) => [
              projectId,
              rows.map((row) => row.workspace_id),
            ],
          ),
        ),
      ).toEqual({
        "remote-p1": ["ws-p1"],
        "remote-p2": ["ws-p2"],
        [NO_PROJECT_ID]: ["ws-np"],
      });
    });

    for (const mock of Object.values(local.http)) {
      expect(mock).not.toHaveBeenCalled();
    }
    expect(Object.hasOwn(store.getState().hosts, "local-host")).toBe(false);
  });

  it("hydrates the other host after the active host switches", async () => {
    const store = createBraidStore();
    const first = createHost(store, "host-a", {
      projects: [project("a-p", "A")],
      threadsByProject: {
        "a-p": [thread({ thread_id: "a-t", project_id: "a-p" })],
      },
    });
    const second = createHost(store, "host-b", {
      projects: [project("b-p", "B")],
      threadsByProject: {
        "b-p": [thread({ thread_id: "b-t", project_id: "b-p" })],
      },
    });
    const queryClient = newQueryClient();
    const clients = [first.client, second.client];
    const { rerender } = render(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator clients={clients} activeHostId="host-a" />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(
        store.getState().hosts["host-b"]?.threads.map((row) => row.thread_id),
      ).toEqual(["b-t"]);
    });
    expect(first.http.listProjects).not.toHaveBeenCalled();
    expect(Object.hasOwn(store.getState().hosts, "host-a")).toBe(false);

    rerender(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator clients={clients} activeHostId="host-b" />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      const host = store.getState().hosts["host-a"];
      expect(host?.projects.map((row) => row.project_id)).toEqual(["a-p"]);
      expect(host?.threads.map((row) => row.thread_id)).toEqual(["a-t"]);
    });
    expect(first.http.listProjects).toHaveBeenCalled();
  });

  it("refetches an inactive host's queries after its status flips offline to connected", async () => {
    const store = createBraidStore();
    const local = createHost(store, "local-host", {
      projects: [project("local-p", "Local")],
      threadsByProject: {
        "local-p": [thread({ thread_id: "local-t", project_id: "local-p" })],
      },
    });
    const remote = createHost(store, "remote-host", {
      projects: [project("remote-p1", "One"), project("remote-p2", "Two")],
      threadsByProject: {
        "remote-p1": [
          thread({ thread_id: "r-t1", project_id: "remote-p1" }),
          thread({ thread_id: "r-t2", project_id: "remote-p1" }),
        ],
        "remote-p2": [thread({ thread_id: "r-t3", project_id: "remote-p2" })],
        [NO_PROJECT_ID]: [
          thread({ thread_id: "r-np", project_id: NO_PROJECT_ID }),
        ],
      },
      noProject: project(NO_PROJECT_ID, "No Project"),
      archivedThreads: [
        thread({
          thread_id: "r-archived",
          project_id: "remote-p1",
          archived_at: 2,
        }),
      ],
      workspacesByProject: {
        "remote-p1": [workspace("ws-p1", "remote-p1")],
        "remote-p2": [workspace("ws-p2", "remote-p2")],
        [NO_PROJECT_ID]: [workspace("ws-np", NO_PROJECT_ID)],
      },
    });
    // Only the queries that run on the first offline mount reject once; the
    // disabled/uncalled routes keep their implementation for the reconnect.
    remote.http.listProjects.mockRejectedValueOnce(new Error("host offline"));
    remote.http.listArchivedThreads?.mockRejectedValueOnce(
      new Error("host offline"),
    );
    remote.http.getNoProject?.mockRejectedValueOnce(new Error("host offline"));
    const queryClient = newQueryClient();
    const clients = [local.client, remote.client];
    const { rerender } = render(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator
          clients={clients}
          activeHostId="local-host"
          statusByHostId={{
            "local-host": "connected",
            "remote-host": "offline",
          }}
        />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(remote.http.listProjects).toHaveBeenCalledTimes(1);
    });
    expect(remote.http.listProjects).toHaveBeenCalledTimes(1);
    expect(Object.hasOwn(store.getState().hosts, "remote-host")).toBe(false);

    // Mirror main.tsx: the reconnect hydrate seeds projects and the first
    // project's threads from the shared store before the sidebar catches up.
    store.setProjects("remote-host", [
      project("remote-p1", "One"),
      project("remote-p2", "Two"),
    ]);
    store.setThreads("remote-host", "remote-p1", [
      thread({ thread_id: "r-t1", project_id: "remote-p1" }),
    ]);

    rerender(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator
          clients={clients}
          activeHostId="local-host"
          statusByHostId={{
            "local-host": "connected",
            "remote-host": "connected",
          }}
        />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      const host = store.getState().hosts["remote-host"];
      expect(host?.projects.map((row) => row.project_id)).toEqual([
        "remote-p1",
        "remote-p2",
      ]);
      expect(host?.threads.map((row) => row.thread_id).sort()).toEqual([
        "r-np",
        "r-t1",
        "r-t2",
        "r-t3",
      ]);
      expect(Object.keys(host?.archivedThreads ?? {})).toEqual(["r-archived"]);
      expect(
        Object.fromEntries(
          Object.entries(host?.workspacesByProject ?? {}).map(
            ([projectId, rows]) => [
              projectId,
              rows.map((row) => row.workspace_id),
            ],
          ),
        ),
      ).toEqual({
        "remote-p1": ["ws-p1"],
        "remote-p2": ["ws-p2"],
        [NO_PROJECT_ID]: ["ws-np"],
      });
    });
    expect(remote.http.listProjects).toHaveBeenCalledTimes(2);

    // Staying connected never loops another refetch.
    rerender(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator
          clients={clients}
          activeHostId="local-host"
          statusByHostId={{
            "local-host": "connected",
            "remote-host": "connected",
          }}
        />
      </QueryClientProvider>,
    );
    await waitFor(() => {
      expect(remote.http.listProjects).toHaveBeenCalledTimes(2);
    });
  });

  it("does not invalidate host queries when mounting already connected", async () => {
    const store = createBraidStore();
    const local = createHost(store, "local-host", {
      projects: [project("local-p", "Local")],
      threadsByProject: {},
    });
    const remote = createHost(store, "remote-host", {
      projects: [project("remote-p", "Remote")],
      threadsByProject: {
        "remote-p": [thread({ thread_id: "r-t", project_id: "remote-p" })],
      },
    });
    const queryClient = newQueryClient();
    const invalidate = vi.spyOn(queryClient, "invalidateQueries");
    render(
      <QueryClientProvider client={queryClient}>
        <MultiHostSidebarHydrator
          clients={[local.client, remote.client]}
          activeHostId="local-host"
          statusByHostId={{
            "local-host": "connected",
            "remote-host": "connected",
          }}
        />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      expect(
        store
          .getState()
          .hosts["remote-host"]?.threads.map((row) => row.thread_id),
      ).toEqual(["r-t"]);
    });
    expect(invalidate).not.toHaveBeenCalled();
  });
});
