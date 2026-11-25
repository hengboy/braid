import type { Project, Thread, Turn } from "@braid/protocol-ts";
import type { QueryKey } from "@tanstack/react-query";
import type { HttpClient } from "./http-client";
import type { HostId } from "./store";

/**
 * A query key that TanStack Query accepts while keeping the `[hostId, domain,
 * ...]` namespace contract.
 */
export type BraidQueryKey = readonly [HostId, string, ...unknown[]] & QueryKey;

/** A ready-to-use `useQuery` descriptor for one host-scoped REST resource. */
export type QueryDescriptor<TData> = {
  queryKey: BraidQueryKey;
  queryFn: () => Promise<TData>;
};

function descriptor<TData>(
  queryKey: BraidQueryKey,
  queryFn: () => Promise<TData>,
): QueryDescriptor<TData> {
  return { queryKey, queryFn };
}

function requireClient(client: HttpClient | undefined): HttpClient {
  if (!client) {
    throw new Error("host-scoped queries require an HttpClient");
  }
  return client;
}

/** Project list queries for one host. */
export const projectKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "project"],
  list: (hostId: HostId, client?: HttpClient): QueryDescriptor<Project[]> =>
    descriptor([hostId, "project", "list"], async () =>
      requireClient(client).listProjects(),
    ),
};

/** Thread list queries for one project on one host. */
export const threadKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "thread"],
  list: (
    hostId: HostId,
    projectId: string,
    client?: HttpClient,
  ): QueryDescriptor<Thread[]> =>
    descriptor([hostId, "thread", "list", projectId], async () =>
      requireClient(client).listThreads(projectId),
    ),
};

/** Turn list queries for one thread on one host. */
export const turnKeys = {
  all: (hostId: HostId): BraidQueryKey => [hostId, "turn"],
  list: (
    hostId: HostId,
    threadId: string,
    client?: HttpClient,
  ): QueryDescriptor<Turn[]> =>
    descriptor([hostId, "turn", "list", threadId], async () =>
      requireClient(client).listTurns(threadId),
    ),
};
